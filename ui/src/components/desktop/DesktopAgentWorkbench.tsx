import { taskOutputDir } from "@/shell/api/taskLogic";
import {
  beginOptimisticLastDownloadDir,
  rollbackLastDownloadDirIfEpoch,
  type OptimisticLastDownloadDirToken,
} from "@/lib/lastDownloadDir";
import { isContinentalPassSpan } from "@/lib/asfFullSceneTask";
import {
  agentBatchViewKey,
  agentMergedBatchViewKey,
  peekResultBatchViewState,
} from "@/lib/resultBatchViewStateStore";
import { taskCardSizeLine } from "@/shell/api/taskCardLogic";
import { formatRunStarted } from "@/shell/api/agentRunBadges";
import {
  createLiveDeltaStore,
  extractLiveSummaryPreview,
  hasLiveDeltaContent,
  useLiveDelta,
  type LiveDeltaStore,
} from "./agent/liveDeltaStore";
import {
  ThreadStateLedger,
  reconcileStreamEventsWithLedger,
  type SessionLedgerMeta,
} from "./agent/threadStateLedger";
import { buildSessionTaskCardLedger } from "./agent/taskCardLedger";
import { GeoComputeLineagePanel } from "./compute/GeoComputeLineagePanel";
import { GeoLineageDrawer } from "./compute/GeoLineageDrawer";
import {
  agentRunSteer,
  agentRunSteerClear,
  agentRunSteerList,
  agentRunSteerWithdraw,
  workspaceV2GetDetail,
  workspaceV2List,
} from "@/lib/workspaceComputeBridge";
import {
  extractAppliedSteerIds,
  extractLatestCompactionStatus,
} from "@/shell/api/agentStreamLogic";
import type {
  GeoComputeOutput,
  SteerChannel,
  SteerItem,
  WorkspaceDetailView,
} from "@/shell/api/workspaceComputeTypes";
import {
  codeRunnerListScripts,
  codeRunnerRegisterScript,
  subscribeCodeRunnerArtifactUpdated,
} from "@/lib/codeRunnerClient";
import {
  resolveCloudGeeRegistrationBbox,
  type CodeRunnerArtifactUpdatedEvent,
  type CodeRunnerFixContext,
  type ExecutableScriptArtifact,
} from "@/shell/api/codeRunnerTypes";
import {
  formatCodeRunnerFixPrompt,
  resolveWorkspaceRootDir,
  resolveWorkspaceRootForCodeRunnerEvent,
  upsertCodeRunnerArtifactsToMapLayerRegistry,
} from "./codeRunner/codeRunnerMapBridge";
import {
  setScriptRegisteredLayers,
  subscribeGlobalCodeRunnerArtifactUpdated,
} from "./codeRunner/codeRunnerSessionStore";
import {
  unifiedMapLayerStore,
} from "@/lib/mapLayers/unifiedMapLayerStore";
import { isEphemeralUnifiedLayer } from "@/lib/mapLayers/unifiedPersistence";
import { useUnifiedMapLayerWorkspace } from "@/lib/mapLayers/useUnifiedMapLayerStore";
import type { MapWorkspaceId } from "@/lib/mapLayers/unifiedTypes";
import type { InlineCodeRunnerScriptOverride } from "./artifacts/ArtifactFilesPanel";

/**
 * DesktopAgentWorkbench.tsx
 * Agent 工作台：集成真实会话环、事件流轮询、计划/确认卡、运行记录与取消
 * 规范：EOStage Agent UI 规范
 */

import React, {
  useState,
  useEffect,
  useMemo,
  useCallback,
  useRef,
} from "react";
import {
  Send,
  Plus,
  Trash2,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Clock,
  AlertTriangle,
  RotateCcw,
  ExternalLink,
  MapPin,
  Calendar,
  Layers,
  PanelLeftClose,
  PanelLeftOpen,
  Check,
  X,
  FileQuestion,
  FolderOpen,
  Search,
  Settings,
  HelpCircle,
  ArrowDown,
  CheckCircle2,
  FileText,
  Download,
  Play,
  Pause,
  ShieldCheck,
  Map as MapIcon,
  Square,
  CheckSquare,
  List,
  ClipboardList,
  Eye,
  EyeOff,
  LocateFixed,
  ChevronUp,
  Blocks,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { Bbox, AoiPreviewOk } from "@/lib/bridge";
import {
  resolveAdminBoundary,
  pickDirectory,
  pickOpenFiles,
  getCredentialStatus,
} from "@/lib/bridge";
import { VectorFeaturePickerModal } from "./VectorFeaturePickerModal";
import { importVectorPreview, previewVectorFromHtml5Files, previewVectorFromNativePaths, useNativeVectorDropTarget, vectorImportErrorMessage, VECTOR_FILE_DIALOG_FILTERS } from "@/lib/vectorDropImport";
import {
  createComposerGisRefAttachment,
  inspectLocalGisFile,
  normalizeDroppedGisPaths,
  pushLocalGisResultToMapLayer,
} from "@/lib/localGisDrop";
import { ChatTokenizedText } from "./agent/ChatTokenizedText";
import {
  getBusySendPrefs,
  getWorkStepsPrefs,
  pickLatestUsageRun,
  shouldExpandToolGroupByDefault,
  shouldFoldIntermediateReplyToTrace,
  shouldHideIntermediateReply,
  subscribeBusySendPrefs,
  subscribeWorkStepsPrefs,
  type BusySendMode,
  type WorkStepsPrefs,
} from "@/lib/performanceAndUsagePrefs";
import {
  WorkbenchMap,
} from "@/components/WorkbenchMap";
import type { GlobeRuntime } from "@/components/WorkbenchGlobeMap";
import type { PlaceLabelMode } from "@/lib/mapPlaceLabels";
import { StatusStateCard } from "@/shell/components/StatusStateCard";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon, EmptyStateWireframe } from "@/components/ui/EmptyStateVisuals";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { AgentMessagesSkeleton } from "@/components/ui/Skeleton";
import { getDesktopShellBridge, isTauriDesktopHost } from "@/lib/desktopShellBridge";
import {
  resolveAgentToolDisplayName,
  resolveAoiSync,
} from "@/shell/api/agentLogic";
import {
  resolveAgentComposerTotalSceneCount,
  type ManualWorkbenchHandoffAvailability,
  type WorkbenchHandoffSnapshot,
} from "@/shell/api/workbenchAgentHandoff";
import {
  geeArtifactGet,
  pushGeeArtifactToMap,
  type GeeArtifactRecord,
} from "@/lib/geeCloudSuiteClient";
import {
  hasHydratedSessionArtifact,
  hydrateSessionArtifactsOnLoad,
} from "@/lib/sessionArtifactHydration";
import { GeeScriptConfirmCard, type GeeOpenInCodeRunnerPayload } from "./GeeScriptConfirmCard";
import { GeoVectorArtifactCard } from "./GeoVectorArtifactCard";
import {
  classifyStreamEvents,
  appendUniqueStreamEvents,
  confirmSnapshotOf,
  buildSendContext,
  errorCancelledWording,
  channelReadinessFromViews,
  type StreamItem,
  type StreamMessageItem,
  type StreamToolGroupItem,
  type StreamPlanCardItem,
  type StreamConfirmCardItem,
  type StreamProgressCardItem,
  type StreamConclusionItem,
  type StreamErrorItem,
  type StreamQuestionCardItem,
  type ExtractedConfirmSnapshot,
  type ChannelReadinessResult,
} from "@/shell/api/agentStreamLogic";
import {
  projectToolGroup,
  projectEvidence,
  buildTaskCardModels,
  projectSearchCard,
  findTerminalProgressForPlan,
  projectPlanStepStatuses,
  progressStatusLineZh,
  exportedFilesByFinalReply,
  isLocalFileExportSnapshot,
  extractLocalFileExportMeta,
} from "@/shell/api/agentConversationLogic";
import { normalizeBoundaryResolveTarget } from "@/lib/spatial/aoiStyle";
import { ORBIT_LEGEND_LABELS_EN } from "@/shell/api/orbitTerms";
import {
  confirmCardSource,
  isSearchToolGroup,
  searchCardContext,
} from "@/shell/api/searchCardSource";
import {
  newlySettledSearchCallIds,
  extractSearchResourceIdFromEvents,
} from "@/shell/api/agentSearchViewSync";
import {
  getBatchPage,
  openOutputDirectory,
} from "@/shell/api";
import type { ApplicationTask, SceneRow, RowTaskState, RowAction } from "@/shell/api/types";
import type {
  WorkbenchDrawMode,
  MapLayerKey,
  GeodataRasterOverlaySpec,
} from "@/components/WorkbenchMap";
import { isEnabledMapProvider, type MapProviderKey } from "@/lib/mapProviders";
import { useWorkbenchMapPreview } from "../../hooks/useWorkbenchMapPreview";
import { useSceneResultGrouping } from "../../hooks/useSceneResultGrouping";
import { useSceneSwipeComparison } from "../../hooks/useSceneSwipeComparison";
import {
  resolveMixedGroupingCapabilities,
  resolveResultListCapabilities,
  resolveResultListDomain,
} from "@/shell/api/resultListContract";
import type { SortState } from "@/shell/api/resultListLogic";
import {
  canonicalAgentDatasetShortName,
  extractSessionBatchesFromEvents,
  filterBatchCollectionByAoi,
  projectAgentSessionBatchCollection,
  resolveAgentSessionSourceLabel,
  sceneIntersectsAoiBbox,
  type AgentSessionBatchEntry,
} from "@/shell/api/agentSessionWorkspace";
import {
  AgentUnifiedResultsDeck,
  resolveAgentBatchShortName,
} from "./agent/AgentMultiBatchResultsView";
import { subscribeDesktopHostEvent } from "@/lib/desktopHostEvents";
import { CatalogResultRow } from "./CatalogResultRow";
import { AgentTaskCard } from "./AgentTaskCard";
import { AgentErrorCard } from "./AgentErrorCard";
import { AgentConclusionCard } from "./AgentConclusionCard";
import { AgentToolGroupCard } from "./AgentToolGroupCard";
import { AgentExportedFileResults } from "./ExportedFileCard";
import { ArtifactFilesPanel } from "./artifacts/ArtifactFilesPanel";
import { McpAppFrame } from "./mcp/McpAppFrame";
import { McpAuxPaneHost } from "./mcp/McpAuxPaneHost";
import {
  MCP_APP_MAX_SEND_MESSAGE_CHARS,
  extractMcpUiCardsFromToolRounds,
} from "@/lib/mcpAppBridge";
import { AgentStatusBadge } from "./agent/agentStatusPresentation";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
import {
  AgentThinkingCard,
  TurnLiveStatusFooter,
  UnifiedTurnProcessHeader,
} from "./agent/AgentThinkingCard";
import {
  extractConciseFileLabel,
  isFileReadOrInspectTool,
} from "./agent/agentToolSemantics";
import { AgentTaskProgressCard } from "./agent/AgentTaskProgressCard";
import { AgentMessageActionBar } from "./agent/AgentMessageActionBar";
import { AgentRevertConfirmDialog } from "./agent/AgentRevertConfirmDialog";
import {
  AgentQuestionCard,
  isPassiveDismissQuestionOption,
} from "./agent/AgentQuestionCard";
import {
  bboxesMatchClosely,
  buildBboxPolygonGeometry,
  isRealNonRectangularPolygon,
  isValidFiniteBbox,
} from "./agent/boundaryLocate";
import { notifyEOStageAccountChanged } from "@/shell/api/eostageAccount";
import { invalidateSubscriptionQuotaCache } from "@/shell/components/settings/ModelChannelsSettingsTab";
import {
  inferResourceIdFromSceneId,
  matchSceneIdFromList,
} from "./agent/AgentMapSceneDrawer";
import {
  AgentComposerEyebrow,
  type QueuedComposerMessage,
} from "./agent/AgentComposerEyebrow";
import { AgentWorkPanel } from "./AgentWorkPanel";
import { countSessionActiveDownloads } from "./agent/sessionDownloadScope";
import {
  MAX_COMPOSER_ATTACHMENTS,
  formatAttachmentSize,
  fromWireAttachments,
  mergeUniqueComposerAttachments,
  readFileAsComposerAttachment,
  toWireAttachments,
  type ComposerAttachment,
  type WireAgentAttachment,
} from "./agent/composerAttachments";
import { ImageLightboxModal, type LightboxImageItem } from "@/components/ui/ImageLightboxModal";
import { createdTaskCount } from "@/shell/api/agentWork";
import {
  resolvePanelOpen,
  resolvePanelMode,
  resolvePanelTab,
  isAuxPanelTab,
  makeAuxPanelTabId,
  openAuxPaneTab,
  touchAuxPaneTab,
  closeAuxPaneTab,
  PANEL_BUTTON_TRANSITION_MS,
  PANEL_DRAG_TRANSITION_MS,
  PANEL_MIN_WIDTH,
  panelWidth,
  clampPanelWidth,
  resolvePanelDragGesture,
  type PanelTransitionSource,
  type PanelTab,
  type AuxPanelTabId,
  type McpAuxPaneDescriptor,
  type PanelOpenIntent,
} from "@/shell/api/agentPanelLogic";
import { prefersReducedMotion } from "@/lib/springDropdownMotion";
import {
  vectorAoiDisplayName,
} from "@/shell/api/agentComposerLogic";
import { notifyChannelsChanged, subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import { subscribeSessionsChanged } from "./useSessionOrganizer";
import {
  parseStoredModelSelection,
  resolveEffectiveModelSelection,
  resolveSelectionHealth,
  filterEnabledChannelGroups,
} from "@/shell/api/channelModels";
import {
  CHANNEL_PREFERENCES_CHANGED_EVENT,
  loadDisabledChannelModels,
  loadDisabledProviders,
} from "@/lib/channelPreferences";
import { setChannelHealth } from "@/shell/api/channelHealth";
import { AgentComposer } from "./AgentComposer";
import {
  readSessionModelSelection,
  saveSessionModelSelection,
} from "@/shell/api/agentModelSelectionMemory";
import {
  acpHistoryDelete,
  acpHistoryList,
  acpHistoryLoad,
  acpRespondPermission,
  acpRespondQuestion,
  acpSessionCancel,
  acpSessionClose,
  acpSessionPrompt,
  acpSessionResume,
  acpSessionSetModel,
  acpSessionStart,
  acpDiscoverAdapters,
  formatAcpShellError,
  onAcpAoiChanged,
  onAcpMapLayerLoad,
  onAcpModelsChanged,
  onAcpPermissionRequest,
  onAcpQuestion,
  onAcpSearchUpdated,
  onAcpSessionUpdate,
  type AcpAdapterId,
  type AcpHistorySessionMetadata,
  type AcpModelInfo,
  type AcpPermissionOption,
  type AcpQuestionEvent,
  type AcpUnlistenFn,
} from "@/lib/acpClient";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import { AcpSessionControlsBar } from "./AcpSessionControlsBar";
import { AcpQuestionCard, type AcpQuestionSubmission } from "./agent/AcpQuestionCard";
import {
  ACP_UI_READONLY_SESSION_PREFIX,
  acpAdapterKey,
  buildAcpPickerAdapters,
  buildAcpSessionStartLaunchOverrides,
  clearAcpReadOnlyNotice,
  extractAcpHistoryIdFromReadOnlyUiId,
  getAcpReadOnlyNotice,
  isAcpAdapterReadyToSend,
  isAcpPromptContinuationCurrent,
  isAcpReadOnlyUiSessionId,
  isSyntheticAcpUiSessionId,
  loadAcpSettingsConfig,
  readSessionExecutionTrack,
  rememberAcpReadOnlyNotice,
  resolveAcpRewindPolicy,
  resolveNativeTargetSessionId,
  resolveTrackSwitchNotice,
  saveSessionExecutionTrack,
  subscribeAcpConfigChanged,
  toAgentMapWorkspaceIdForSession,
  toBackendSessionIdForAcp,
  type AcpPickerAdapterItem,
  type AgentExecutionTrack,
} from "@/lib/acpConfig";
import {
  buildAcpPermissionResolutionProgressEvent,
  dispatchAcpAoiChanged,
  dispatchAcpMapLayerLoad,
  dispatchAcpSearchUpdated,
  finalizeAcpTurnEvents,
  hydrateAcpHistoryRecordToEvents,
  isAcpPermissionPlanId,
  mergeAcpStreamEvents,
  normalizeAcpPermissionRequestToConfirmCard,
  normalizeAcpSessionUpdate,
  parseAcpPermissionPlanId,
  resolveAcpPermissionOptionId,
  type AcpStreamNormalizationState,
} from "@/shell/api/acpEventBridge";
import { AgentConfirmCard } from "./AgentConfirmCard";
import { AgentPlanCard } from "./AgentPlanCard";
import { useAgentActiveSession } from "./agentSessionHooks";
import { useAgentActivityNotifier } from "./agentActivityHooks";
import {
  rememberApprovedOutputDir,
  recallApprovedOutputDir,
  rememberApprovedNisarSubset,
} from "@/shell/api/approvedOutputDirMemory";
import {
  projectApproval,
  planAutoCancel,
  autoCancelOutcomeText,
} from "@/shell/api/approvalLogic";
import { executeAutoCancel } from "@/shell/api/autoCancelFlow";
import type {
  AgentSessionSummary,
  AgentRunSummary,
  AgentWorkItem,
  AgentStreamEvent,
  AgentChannelView,
  AgentPermissionMode,
  AgentPermissionModeView,
  AgentLiveDeltaPayload,
} from "@/shell/api/agentBridgeTypes";
import {
  sessionTitleFromRequest,
  resolveActiveSession,
} from "@/shell/api/agentHistoryLogic";
import { stripSkillPromptBlocks } from "@/lib/skillPromptBlocks";
import { truncateMiddle } from "@/shell/api/rowProjection";
import { explainErrorCode, explainActionError } from "@/shell/api/errorExplanations";
import {
  applyPendingSessionMode,
  displayedPermissionView,
} from "@/shell/api/agentPermissionLogic";
import {
  agentCreatedTaskIds,
  stopAllSummary,
} from "@/shell/api/stopAllLogic";
import type {
  AgentStopAllResult,
  AgentModelSelection,
  AgentQuestionAnswer,
  AgentToolRoundPayload,
} from "@/lib/generated/v3-contracts";
import {
  createFixtureEvents__fixture,
  createFixtureSessions__fixture,
  createFixtureRuns__fixture,
  createFixtureChannelViews__fixture,
  createFixturePermissionView__fixture,
  createFixtureStopAllResult__fixture,
} from "@/shell/api/agentWorkbenchFixture";

// 生产构建 DCE 常量折叠门控：生产环境下为 null，所有 fixture 模块及数据将被构建工具彻底剔除
const fixtureEventsFactory = import.meta.env.DEV ? createFixtureEvents__fixture : null;
const fixtureSessionsFactory = import.meta.env.DEV ? createFixtureSessions__fixture : null;
const fixtureRunsFactory = import.meta.env.DEV ? createFixtureRuns__fixture : null;
const fixtureChannelsFactory = import.meta.env.DEV ? createFixtureChannelViews__fixture : null;
const fixturePermissionViewFactory = import.meta.env.DEV ? createFixturePermissionView__fixture : null;

export const historyFixtureSessionsFactory = fixtureSessionsFactory;
export const stopAllFixtureFactory = import.meta.env.DEV ? createFixtureStopAllResult__fixture : null;

const runThinkingStartedAtCache = new Map<string, number>();

function ensureCachedRunStartedAt(runId: string, candidateMs?: number | null): number {
  const existing = runThinkingStartedAtCache.get(runId);
  if (typeof candidateMs === "number" && Number.isFinite(candidateMs) && candidateMs > 0) {
    const best = existing !== undefined ? Math.min(existing, candidateMs) : candidateMs;
    runThinkingStartedAtCache.set(runId, best);
    return best;
  }
  if (existing !== undefined) return existing;
  const now = Date.now();
  runThinkingStartedAtCache.set(runId, now);
  return now;
}

export interface DesktopAgentWorkbenchProps {
  /** 全局默认下载目录（= 存储根设置），确认卡「使用默认目录」用 */
  defaultDownloadDir?: string;
  /** 数据源中文名（resource_id -> display_name_zh），计划卡检索披露用 */
  sourceNames?: Readonly<Record<string, string>>;
  openSessionId?: string | null;
  newChatNonce?: number;
  workbenchAoi?: Bbox | null;
  aoiLabel?: string;
  timeRange?: { start: string | null; end: string | null } | null;
  sourceId?: string | null;
  onUpdateWorkbenchAoi?: (
    aoi: Bbox,
    aoiName?: string,
    geometry?: Record<string, unknown> | null,
    originatingSessionId?: string | null,
  ) => void;
  onOpenDownloadCenter?: (taskId?: string) => void;
  onOpenSettings?: (category?: "network" | "models" | "accounts" | "auth" | "performance_usage" | "work_steps") => void;
  onDrawRectRequest?: () => void;
  onLocateAdminBoundary?: () => void;
  onAgentChannelSelect?: (id: string) => void;
  agentTasks?: ApplicationTask[];
  refreshAgentTasks?: () => Promise<ApplicationTask[]>;
  onTaskAction?: (
    taskId: string,
    revision: number,
    action: "pause" | "resume" | "cancel" | "retry"
  ) => Promise<void>;
  onViewOnMap?: () => void;
  onActiveSessionTitleChange?: (title: string | null) => void;
  onActiveSessionChange?: (sessionId: string | null) => void;
  onAgentSearchSettled?: (info: { resourceId: string | null }) => void;
  onAgentSessionBatchSettled?: (info: {
    sessionId: string | null;
    batchId: string | null;
    resourceId: string | null;
    loadedCount: number | null;
    totalCount: number | null;
    selectThisBatch?: boolean;
  }) => void | Promise<void>;
  onSessionCreatedSnapshot?: (sessionId: string) => void | Promise<void>;
  onAgentSessionTruncated?: (info: {
    sessionId: string;
    beforeSeq?: number;
    keptBatchIds: string[];
    restoreWorkspace: boolean;
    aoiRestored: boolean;
    workspaceRestored: boolean;
    cancelledTaskIds: string[];
  }) => void | Promise<void>;
  batchTotalCount?: number | null;
  focusBoundsRequest?: { bbox: Bbox; nonce: number } | null;
  onAgentActivityChange?: (activity: { liveRunIds: string[]; agentTaskIds: string[] }) => void;
  onActivityChanged?: () => void;
  onStopAllEvent?: (sessionId: string, seq: number, payload: AgentStopAllResult) => void;
  sidebarWidth?: number;
  panelOpen?: boolean;
  onPanelOpenChange?: (open: boolean) => void;
  scenes?: SceneRow[];
  rowStates?: Map<string, RowTaskState>;
  selectedSceneId?: string | null;
  onSelectScene?: (sceneId: string | null) => void;
  checkedSceneIds?: Set<string>;
  onToggleCheckScene?: (sceneId: string) => void;
  onToggleCheckAll?: () => void;
  onRowAction?: (itemId: string, action: RowAction) => void;
  creatingItemIds?: Set<string>;
  onDownloadChecked?: () => void;
  downloadBusy?: boolean;
  workingGeometry?: Record<string, unknown> | null;
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  batchId?: string | null;
  sessionBatches?: readonly AgentSessionBatchEntry[];
  activeBatchFilter?: "all" | string;
  clearedEventSeq?: number | null;
  layersClearNonce?: number;
  onSelectBatchFilter?: (filter: "all" | string) => void;
  onOpenInMapWorkbench?: (
    resourceId?: string | null,
    batchId?: string | null
  ) => void | Promise<void>;
  onSyncWorkingAoi?: () => void | Promise<void>;
  pendingWorkbenchHandoff?: WorkbenchHandoffSnapshot | null;
  onDismissWorkbenchHandoff?: (expectedSnapshotId?: string) => void;
  onCancelWorkbenchHandoff?: (expectedSnapshotId?: string) => void;
  onRestoreWorkbenchHandoff?: (snapshot: WorkbenchHandoffSnapshot) => void;
  onActivateWorkbenchHandoff?: (snapshot: WorkbenchHandoffSnapshot) => Promise<void>;
  manualWorkbenchHandoffAvailability?: ManualWorkbenchHandoffAvailability | null;
  onPullFromManualWorkbench?: () => void;
  drawMode?: WorkbenchDrawMode;
  drawActive?: boolean;
  onDrawModeChange?: (mode: WorkbenchDrawMode) => void;
  onDrawActiveChange?: (active: boolean) => void;
  onClearLayers?: () => void;
  onRectDraw?: (bbox: Bbox) => void;
  onPolygonDraw?: (polygon: any) => void;
  onPointDraw?: (lat: number, lng: number) => void;
  mapLayerKey?: MapLayerKey;
  onMapLayerChange?: (key: MapLayerKey) => void;
  mapGlobeMode?: boolean;
  onMapGlobeModeChange?: (enabled: boolean) => void;
  mapTerrainEnabled?: boolean;
  onMapTerrainEnabledChange?: (enabled: boolean) => void;
  mapPlaceLabelMode?: PlaceLabelMode;
  onMapPlaceLabelModeChange?: (mode: PlaceLabelMode) => void;
  mapWorldBoundaryEnabled?: boolean;
  onMapWorldBoundaryEnabledChange?: (enabled: boolean) => void;
  resizeSuspended?: boolean;
  globeRuntimeLoader?: () => Promise<GlobeRuntime>;
  globeImageLoader?: (url: string) => Promise<HTMLImageElement>;
  tiandituToken?: string;
  onOpenTileDownloadWorkbench?: (suggestedTileSource: string) => void;
  /** Defer the bottom-right credential readiness toast while Welcome Onboarding or Guided Tour overlays occupy the same corner. */
  suppressReadinessCallout?: boolean;
  forcedSubscene?:
    | "plan-pending"
    | "confirm-pending"
    | "confirm-approved"
    | "confirm-expired"
    | "card-dir-default"
    | "card-dir-empty"
    | "card-dir-model"
    | "card-dir-message"
    | "message-dir-ref"
    | "plan-disclosure"
    | "conclusion"
    | "exported-files"
    | "reasoning-refused"
    | "model-truncated"
    | "conversation-full"
    | "harness-tool-states"
    | "no-channel"
    | null;
}


const LOCAL_STORAGE_PANEL_WIDTH_KEY = "eostage.agent.panelWidth";

function readPersistedPanelWidth(): number | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    const raw = window.localStorage.getItem(LOCAL_STORAGE_PANEL_WIDTH_KEY);
    if (!raw) return null;
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  } catch {
    return null;
  }
}

function writePersistedPanelWidth(width: number | null): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    if (width === null) {
      window.localStorage.removeItem(LOCAL_STORAGE_PANEL_WIDTH_KEY);
    } else {
      window.localStorage.setItem(LOCAL_STORAGE_PANEL_WIDTH_KEY, String(Math.round(width)));
    }
  } catch {
    // ignore
  }
}


export function normalizeAgentBasemapKey(raw: string): MapLayerKey | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (isEnabledMapProvider(trimmed as MapProviderKey)) {
    return trimmed as MapLayerKey;
  }
  const lower = trimmed.toLowerCase();
  const aliasMap: Record<string, MapProviderKey> = {
    satellite: "arcgisSatellite",
    imagery: "arcgisSatellite",
    arcgis_satellite: "arcgisSatellite",
    arcgissatellite: "arcgisSatellite",
    卫星: "arcgisSatellite",
    卫星影像: "arcgisSatellite",
    topo: "arcgisTopo",
    terrain: "arcgisTopo",
    arcgis_topo: "arcgisTopo",
    arcgistopo: "arcgisTopo",
    地形: "arcgisTopo",
    地形图: "arcgisTopo",
    opentopo: "openTopoMap",
    opentopomap: "openTopoMap",
    street: "arcgisStreet",
    streets: "arcgisStreet",
    arcgis_street: "arcgisStreet",
    arcgisstreet: "arcgisStreet",
    街道: "arcgisStreet",
    openstreetmap: "osm",
    light: "cartoLight",
    carto_light: "cartoLight",
    cartolight: "cartoLight",
    浅色: "cartoLight",
    dark: "cartoDark",
    carto_dark: "cartoDark",
    cartodark: "cartoDark",
    深色: "cartoDark",
    tianditu_terrain: "tiandituTerrain",
    tiandituterrain: "tiandituTerrain",
    天地图地形: "tiandituTerrain",
    tianditu_satellite: "tiandituSatellite",
    tianditusatellite: "tiandituSatellite",
    tianditu_vector: "tiandituVector",
    tiandituvector: "tiandituVector",
    google_satellite: "googleSatellite",
    googlesatellite: "googleSatellite",
    google_map: "googleMap",
    googlemap: "googleMap",
    google_hybrid: "googleHybrid",
    googlehybrid: "googleHybrid",
    gaode_satellite: "gaodeSatellite",
    gaodesatellite: "gaodeSatellite",
    gaode_map: "gaodeMap",
    gaodemap: "gaodeMap",
    arcgis_hillshade: "arcgisHillshade",
    arcgishillshade: "arcgisHillshade",
    hillshade: "arcgisHillshade",
    山体阴影: "arcgisHillshade",
    arcgis_hillshade_dark: "arcgisHillshadeDark",
    arcgishillshadedark: "arcgisHillshadeDark",
    hillshade_dark: "arcgisHillshadeDark",
    dark_hillshade: "arcgisHillshadeDark",
    暗色山体阴影: "arcgisHillshadeDark",
    arcgis_light_gray: "arcgisLightGray",
    arcgislightgray: "arcgisLightGray",
    light_gray: "arcgisLightGray",
    浅灰: "arcgisLightGray",
    arcgis_dark_gray: "arcgisDarkGray",
    arcgisdarkgray: "arcgisDarkGray",
    dark_gray: "arcgisDarkGray",
    深灰: "arcgisDarkGray",
    arcgis_ocean: "arcgisOcean",
    arcgisocean: "arcgisOcean",
    ocean: "arcgisOcean",
    海洋: "arcgisOcean",
    eox_sentinel2: "eoxSentinel2",
    eoxsentinel2: "eoxSentinel2",
    eox_sentinel2_2024: "eoxSentinel2",
    eoxsentinel22024: "eoxSentinel2",
    eox_black_marble: "eoxBlackMarble",
    eoxblackmarble: "eoxBlackMarble",
    black_marble: "eoxBlackMarble",
    blackmarble: "eoxBlackMarble",
    夜光: "eoxBlackMarble",
    夜间灯光: "eoxBlackMarble",
    nasa_blue_marble: "nasaBlueMarble",
    nasabluemarble: "nasaBlueMarble",
    blue_marble: "nasaBlueMarble",
  };
  const mapped = aliasMap[lower];
  return mapped && isEnabledMapProvider(mapped) ? mapped : null;
}

function extractToolGroupFocusTarget(
  item: StreamToolGroupItem,
  allEvents?: readonly AgentStreamEvent[]
): {
  itemIds: string[];
  batchId: string | null;
} {
  const itemIds: string[] = [];
  let batchId: string | null = null;
  for (const round of item.rounds) {
    const rec = round as unknown as Record<string, unknown>;
    const subCalls = Array.isArray(rec.calls) ? (rec.calls as Record<string, unknown>[]) : [rec];
    for (const callObj of subCalls) {
      for (const container of [callObj, callObj.args, callObj.output, callObj.result]) {
        if (!container || typeof container !== "object") continue;
        const obj = container as Record<string, unknown>;
        if (!batchId && typeof obj.batch_id === "string" && obj.batch_id.trim()) {
          batchId = obj.batch_id.trim();
        }
        if (Array.isArray(obj.item_ids)) {
          for (const id of obj.item_ids) {
            if (typeof id === "string" && id.trim() && !itemIds.includes(id.trim())) {
              itemIds.push(id.trim());
            }
          }
        }
        if (typeof obj.scene_id === "string" && obj.scene_id.trim() && !itemIds.includes(obj.scene_id.trim())) {
          itemIds.push(obj.scene_id.trim());
        }
      }
    }
  }
  if (!batchId && allEvents && item.run_id) {
    for (const ev of allEvents) {
      if (ev.kind !== "workspace_sync") continue;
      const p = (ev.payload || {}) as Record<string, unknown>;
      if (p.run_id === item.run_id && p.action === "search_updated" && typeof p.batch_id === "string" && p.batch_id.trim()) {
        batchId = p.batch_id.trim();
      }
    }
  }
  return { itemIds, batchId };
}

function extractConfirmFocusTarget(item: StreamConfirmCardItem): {
  itemIds: string[];
  batchId: string | null;
} {
  const snap = (item.snapshot || {}) as Record<string, unknown>;
  const batchId =
    typeof snap.batch_id === "string" && snap.batch_id.trim() ? snap.batch_id.trim() : null;
  const itemIds = Array.isArray(snap.item_ids)
    ? snap.item_ids.filter((id): id is string => typeof id === "string" && id.trim().length > 0)
    : [];
  return { itemIds, batchId };
}

const EMPTY_AGENT_TASKS: ApplicationTask[] = [];
const EMPTY_SCENES: SceneRow[] = [];
const EMPTY_ROW_STATES: Map<string, RowTaskState> = new Map();
const EMPTY_STRING_SET: Set<string> = new Set();

/**
 * 归一化推理文本，仅用于「独立思考块」与「中间正文内联推理」的精确去重：
 * 折叠空白并裁掉首尾空格，保证两段来源相同但排版略有差异的推理能被识别为同一条。
 */
function normalizeInlineReasoning(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/** 同一回合的 message/conclusion 终态可能重复投递同一份终稿，仅用于精确去重。 */
function normalizeTerminalReplyText(text: string): string {
  // 只统一换行符；不能折叠内部空白，否则代码块缩进或 Markdown 软换行可能改变语义。
  return text.replace(/\r\n?/g, "\n");
}

interface TurnWorkProcessTreeProps {
  turnKey: string;
  turnRunId?: string | null;
  activeSessionId?: string | null;
  isActive: boolean;
  isPaused?: boolean;
  isCancelling?: boolean;
  pausedAccumMs?: number;
  pauseStartedAtMs?: number | null;
  frozenAtMs?: number | null;
  isExpanded: boolean;
  onToggle?: () => void;
  onToggleTurn?: (turnKey: string, currentExpanded: boolean) => void;
  startedAtMs: number | null;
  durationMs: number;
  toolStepCount: number;
  runningToolHint: string | null;
  latestActionSummary?: string | null;
  liveSummaryPreview?: string | null;
  liveReasoningText?: string | null;
  liveThinkingStatus?: "idle" | "thinking" | "done";
  liveDeltaStore?: LiveDeltaStore;
  hasEmbeddedLiveLeaf?: boolean;
  hasEmbeddedLiveThinking?: boolean;
  classifiedItems?: readonly StreamItem[];
  isContinuation?: boolean;
  children: React.ReactNode;
}

interface ActiveTurnLiveHeaderProps {
  turnKey: string;
  turnRunId?: string | null;
  activeSessionId?: string | null;
  isActive: boolean;
  isPaused?: boolean;
  isCancelling?: boolean;
  pausedAccumMs?: number;
  pauseStartedAtMs?: number | null;
  frozenAtMs?: number | null;
  isExpanded: boolean;
  onToggle: () => void;
  startedAtMs: number | null;
  durationMs: number;
  toolStepCount: number;
  runningToolHint: string | null;
  latestActionSummary?: string | null;
  liveDeltaStore: LiveDeltaStore;
  isContinuation?: boolean;
}

const NOOP_LIVE_DELTA_SUBSCRIBE = () => () => {};
const NULL_LIVE_DELTA_SNAPSHOT = () => null;

const ActiveTurnLiveHeader = React.memo(function ActiveTurnLiveHeader({
  liveDeltaStore,
  turnRunId,
  activeSessionId,
  isActive,
  isExpanded,
  ...rest
}: ActiveTurnLiveHeaderProps) {
  const shouldSubscribe = isActive && !isExpanded;
  const getPreview = useCallback(
    () =>
      shouldSubscribe
        ? extractLiveSummaryPreview(
            liveDeltaStore.getSnapshot(),
            turnRunId ?? null,
            activeSessionId ?? null
          )
        : null,
    [shouldSubscribe, liveDeltaStore, turnRunId, activeSessionId]
  );
  const liveSummaryPreview = React.useSyncExternalStore(
    shouldSubscribe ? liveDeltaStore.subscribe : NOOP_LIVE_DELTA_SUBSCRIBE,
    shouldSubscribe ? getPreview : NULL_LIVE_DELTA_SNAPSHOT,
    NULL_LIVE_DELTA_SNAPSHOT
  );
  return (
    <UnifiedTurnProcessHeader
      {...rest}
      isActive={isActive}
      isExpanded={isExpanded}
      liveSummaryPreview={liveSummaryPreview}
    />
  );
});

const FALSE_LIVE_DELTA_SNAPSHOT = () => false;

function hasClassifiedThinkingStep(
  classifiedItems: readonly StreamItem[] | undefined,
  runId: string,
  stepIndex: number
): boolean {
  if (!classifiedItems || classifiedItems.length === 0) return false;
  return classifiedItems.some(
    (it) =>
      it.kind === "thinking" &&
      it.run_id === runId &&
      it.step_index === stepIndex
  );
}

const ActiveTurnLiveFooter = React.memo(function ActiveTurnLiveFooter({
  liveDeltaStore,
  turnRunId,
  activeSessionId,
  isActive,
  isPaused,
  isCancelling,
  isExpanded = false,
  hasEmbeddedLiveLeaf = false,
  hasEmbeddedLiveThinking = false,
  classifiedItems,
}: {
  liveDeltaStore: LiveDeltaStore;
  turnRunId?: string | null;
  activeSessionId?: string | null;
  isActive: boolean;
  isPaused?: boolean;
  isCancelling?: boolean;
  isExpanded?: boolean;
  hasEmbeddedLiveLeaf?: boolean;
  hasEmbeddedLiveThinking?: boolean;
  classifiedItems?: readonly StreamItem[];
}) {
  const effectiveActive = isActive && !isPaused && !isCancelling;
  const getLiveThinking = useCallback(() => {
    if (!effectiveActive) return null;
    const snap = liveDeltaStore.getSnapshot();
    if (!snap) return null;
    if (turnRunId && snap.runId !== turnRunId) return null;
    if (activeSessionId && snap.sessionId && snap.sessionId !== activeSessionId) return null;
    return snap.thinkingText.trim().length > 0 ? snap.thinkingText : null;
  }, [effectiveActive, liveDeltaStore, turnRunId, activeSessionId]);
  const getEmbeddedLiveThinkingVisible = useCallback(() => {
    if (!effectiveActive || !isExpanded || !hasEmbeddedLiveLeaf) return false;
    const snap = liveDeltaStore.getSnapshot();
    if (!snap) return false;
    if (turnRunId && snap.runId !== turnRunId) return false;
    if (activeSessionId && snap.sessionId && snap.sessionId !== activeSessionId) return false;
    if (snap.thinkingStatus !== "thinking") return false;
    if (hasClassifiedThinkingStep(classifiedItems, snap.runId, snap.stepIndex)) return false;
    return true;
  }, [
    effectiveActive,
    isExpanded,
    hasEmbeddedLiveLeaf,
    liveDeltaStore,
    turnRunId,
    activeSessionId,
    classifiedItems,
  ]);
  const liveReasoningText = React.useSyncExternalStore(
    effectiveActive ? liveDeltaStore.subscribe : NOOP_LIVE_DELTA_SUBSCRIBE,
    effectiveActive ? getLiveThinking : NULL_LIVE_DELTA_SNAPSHOT,
    NULL_LIVE_DELTA_SNAPSHOT
  );
  const shouldSubscribeEmbeddedLive =
    effectiveActive && isExpanded && hasEmbeddedLiveLeaf && !hasEmbeddedLiveThinking;
  const isEmbeddedLiveThinkingVisible = React.useSyncExternalStore(
    shouldSubscribeEmbeddedLive
      ? liveDeltaStore.subscribe
      : NOOP_LIVE_DELTA_SUBSCRIBE,
    shouldSubscribeEmbeddedLive
      ? getEmbeddedLiveThinkingVisible
      : FALSE_LIVE_DELTA_SNAPSHOT,
    FALSE_LIVE_DELTA_SNAPSHOT
  );
  if (
    (effectiveActive && isExpanded && hasEmbeddedLiveThinking) ||
    isEmbeddedLiveThinkingVisible
  ) {
    return null;
  }
  return (
    <TurnLiveStatusFooter
      isActive={isActive}
      isPaused={isPaused}
      isCancelling={isCancelling}
      liveReasoningText={liveReasoningText}
    />
  );
});

export const TurnWorkProcessTree = React.memo(function TurnWorkProcessTree({
  turnKey,
  turnRunId,
  activeSessionId,
  isActive,
  isPaused,
  isCancelling,
  pausedAccumMs,
  pauseStartedAtMs,
  frozenAtMs,
  isExpanded,
  onToggle,
  onToggleTurn,
  startedAtMs,
  durationMs,
  toolStepCount,
  runningToolHint,
  latestActionSummary = null,
  liveSummaryPreview = null,
  liveReasoningText = null,
  liveThinkingStatus,
  liveDeltaStore,
  hasEmbeddedLiveLeaf = false,
  hasEmbeddedLiveThinking = false,
  classifiedItems,
  isContinuation = false,
  children,
}: TurnWorkProcessTreeProps) {
  const handleToggle = useCallback(() => {
    if (onToggleTurn) {
      onToggleTurn(turnKey, isExpanded);
    } else if (onToggle) {
      onToggle();
    }
  }, [isExpanded, onToggle, onToggleTurn, turnKey]);

  return (
    <div
      data-testid="agent-turn-process-block"
      data-turn-continuation={isContinuation ? "true" : "false"}
      className="flex flex-col gap-0.5 w-full"
    >
      {/* liveDeltaStore 存在时统一使用 ActiveTurnLiveHeader（叶子订阅 liveDeltaStore）；
          不能在 isActive 变化时切换组件类型，否则头部会被卸载重挂载（丢失焦点/状态、测试引用失效） */}
      {liveDeltaStore ? (
        <ActiveTurnLiveHeader
          key={`turn-fold-${turnKey}`}
          turnKey={turnKey}
          turnRunId={turnRunId}
          activeSessionId={activeSessionId}
          isActive={isActive}
          isPaused={isPaused}
          isCancelling={isCancelling}
          pausedAccumMs={pausedAccumMs}
          pauseStartedAtMs={pauseStartedAtMs}
          frozenAtMs={frozenAtMs}
          isExpanded={isExpanded}
          onToggle={handleToggle}
          startedAtMs={startedAtMs}
          durationMs={durationMs}
          toolStepCount={toolStepCount}
          runningToolHint={runningToolHint}
          latestActionSummary={latestActionSummary}
          liveDeltaStore={liveDeltaStore}
          isContinuation={isContinuation}
        />
      ) : (
        <UnifiedTurnProcessHeader
          key={`turn-fold-${turnKey}`}
          turnKey={turnKey}
          isActive={isActive}
          isPaused={isPaused}
          isCancelling={isCancelling}
          pausedAccumMs={pausedAccumMs}
          pauseStartedAtMs={pauseStartedAtMs}
          frozenAtMs={frozenAtMs}
          isExpanded={isExpanded}
          onToggle={handleToggle}
          startedAtMs={startedAtMs}
          durationMs={durationMs}
          toolStepCount={toolStepCount}
          runningToolHint={runningToolHint}
          latestActionSummary={latestActionSummary}
          liveSummaryPreview={liveSummaryPreview}
          isContinuation={isContinuation}
        />
      )}
      {isExpanded && (
        <div
          data-testid="agent-turn-process-tree-body"
          className="ml-[6px] border-l border-black/10 dark:border-white/10 pl-3.5 flex flex-col gap-0.5 py-1 w-full"
        >
          {children}
        </div>
      )}
      {liveDeltaStore ? (
        <ActiveTurnLiveFooter
          liveDeltaStore={liveDeltaStore}
          turnRunId={turnRunId}
          activeSessionId={activeSessionId}
          isActive={isActive}
          isPaused={isPaused}
          isCancelling={isCancelling}
          isExpanded={isExpanded}
          hasEmbeddedLiveLeaf={hasEmbeddedLiveLeaf}
          hasEmbeddedLiveThinking={hasEmbeddedLiveThinking}
          classifiedItems={classifiedItems}
        />
      ) : !(
          isExpanded &&
          (hasEmbeddedLiveThinking ||
            (hasEmbeddedLiveLeaf && liveThinkingStatus === "thinking"))
        ) ? (
        <TurnLiveStatusFooter
          isActive={isActive}
          isPaused={isPaused}
          isCancelling={isCancelling}
          liveReasoningText={liveReasoningText}
        />
      ) : null}
    </div>
  );
});

interface ActiveEmbeddedLiveDeltaLeafProps {
  liveDeltaStore: LiveDeltaStore;
  activeRunId: string;
  activeSessionId: string | null;
  activeRunStartedAtMs: number | null;
  classifiedItems: StreamItem[];
  outerActive: boolean;
  maxDurationMs?: number;
  outerWorkClock?: {
    startedAtMs: number;
    pausedAccumMs: number;
    pauseStartedAtMs: number | null;
    frozenAtMs: number | null;
  };
  stepDetailMode: "concise" | "detailed";
}

export const ActiveEmbeddedLiveDeltaLeaf = React.memo(function ActiveEmbeddedLiveDeltaLeaf({
  liveDeltaStore,
  activeRunId,
  activeSessionId,
  activeRunStartedAtMs,
  classifiedItems,
  outerActive,
  maxDurationMs,
  outerWorkClock,
  stepDetailMode,
}: ActiveEmbeddedLiveDeltaLeafProps) {
  const liveDelta = useLiveDelta(liveDeltaStore);
  const [liveThinkingExpanded, setLiveThinkingExpanded] = useState(true);
  const [liveDeltaMinHeight, setLiveDeltaMinHeight] = useState(0);
  const innerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setLiveDeltaMinHeight(0);
    setLiveThinkingExpanded(true);
  }, [activeRunId, activeSessionId]);

  const showContent = hasLiveDeltaContent(liveDelta, activeRunId, activeSessionId);

  useEffect(() => {
    const el = innerRef.current;
    if (!liveThinkingExpanded) {
      setLiveDeltaMinHeight(0);
      return;
    }
    if (!el || !showContent) return;
    const measure = () => {
      const nextHeight = Math.ceil(el.getBoundingClientRect().height);
      if (nextHeight > 0) {
        setLiveDeltaMinHeight((prev) => (nextHeight > prev ? nextHeight : prev));
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [liveThinkingExpanded, showContent]);

  if (!showContent || !liveDelta) return null;

  return (
    <div
      data-testid="agent-live-delta-preview"
      style={{
        minHeight:
          liveThinkingExpanded && liveDeltaMinHeight > 0
            ? `${liveDeltaMinHeight}px`
            : undefined,
      }}
      className="flex flex-col w-full select-text"
    >
      <div
        ref={innerRef}
        className="flex-1 min-w-0 flex flex-col gap-1.5 select-text"
      >
        {!hasClassifiedThinkingStep(classifiedItems, liveDelta.runId, liveDelta.stepIndex) && (
          <AgentThinkingCard
            status={liveDelta.thinkingStatus}
            thinkingText={liveDelta.thinkingText}
            startedAtMs={liveDelta.startedAtMs ?? activeRunStartedAtMs}
            durationMs={liveDelta.durationMs}
            outerActive={outerActive}
            maxDurationMs={maxDurationMs}
            outerWorkClock={outerWorkClock}
            onExpandedChange={(exp) => {
              setLiveThinkingExpanded(exp);
              if (!exp) setLiveDeltaMinHeight(0);
            }}
            embeddedInTurn
            stepDetailMode={stepDetailMode}
          />
        )}
        {liveDelta.assistantText.trim().length > 0 && (
          <div className="px-1.5 py-0.5 text-xs leading-[1.65] text-sp-text-secondary break-words select-text">
            <AgentMarkdownRenderer content={liveDelta.assistantText} streaming />
          </div>
        )}
      </div>
    </div>
  );
});

interface ActiveStandaloneLiveDeltaLeafProps {
  liveDeltaStore: LiveDeltaStore;
  activeRunId: string;
  activeSessionId: string | null;
  activeRunStartedAtMs: number | null;
  activeRunParked: boolean;
  activeRunParkedForQuestion?: boolean;
  activeRunCancelling: boolean;
  classifiedItems: StreamItem[];
  byRunId: ReadonlyMap<
    string,
    {
      isActive: boolean;
      isPaused: boolean;
      isCancelling: boolean;
      pausedAccumMs: number;
      pauseStartedAtMs: number | null;
      frozenAtMs: number | null;
      startedAtMs: number | null;
      durationMs: number;
    }
  >;
  parkedClockByRun: Readonly<Record<string, ParkedClockEntry>>;
  cancellingRunFrozenAt: Readonly<Record<string, number>>;
  stepDetailMode: "concise" | "detailed";
}

const ActiveStandaloneLiveDeltaLeaf = React.memo(function ActiveStandaloneLiveDeltaLeaf({
  liveDeltaStore,
  activeRunId,
  activeSessionId,
  activeRunStartedAtMs,
  activeRunParked,
  activeRunParkedForQuestion = false,
  activeRunCancelling,
  classifiedItems,
  byRunId,
  parkedClockByRun,
  cancellingRunFrozenAt,
  stepDetailMode,
}: ActiveStandaloneLiveDeltaLeafProps) {
  const liveDelta = useLiveDelta(liveDeltaStore);
  const [liveThinkingExpanded, setLiveThinkingExpanded] = useState(true);
  const [liveDeltaMinHeight, setLiveDeltaMinHeight] = useState(0);
  const innerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setLiveDeltaMinHeight(0);
    setLiveThinkingExpanded(true);
  }, [activeRunId, activeSessionId]);

  const showContent = hasLiveDeltaContent(liveDelta, activeRunId, activeSessionId);

  useEffect(() => {
    const el = innerRef.current;
    if (!liveThinkingExpanded) {
      setLiveDeltaMinHeight(0);
      return;
    }
    if (!el || !showContent) return;
    const measure = () => {
      const nextHeight = Math.ceil(el.getBoundingClientRect().height);
      if (nextHeight > 0) {
        setLiveDeltaMinHeight((prev) => (nextHeight > prev ? nextHeight : prev));
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [liveThinkingExpanded, showContent]);

  if (!activeRunParkedForQuestion && showContent && liveDelta) {
    const liveRunMeta = byRunId.get(liveDelta.runId);
    const liveOuterActive = liveRunMeta
      ? liveRunMeta.isActive
      : Boolean(
          liveDelta.runId === activeRunId &&
            !activeRunParked &&
            !activeRunCancelling
        );
    const liveOuterClock =
      liveRunMeta && liveRunMeta.startedAtMs
        ? {
            startedAtMs: liveRunMeta.startedAtMs,
            pausedAccumMs: liveRunMeta.pausedAccumMs,
            pauseStartedAtMs: liveRunMeta.pauseStartedAtMs,
            frozenAtMs: liveRunMeta.frozenAtMs,
          }
        : activeRunStartedAtMs
          ? {
              startedAtMs: activeRunStartedAtMs,
              pausedAccumMs:
                parkedClockByRun[liveDelta.runId]?.pausedAccumMs ?? 0,
              pauseStartedAtMs:
                parkedClockByRun[liveDelta.runId]?.pauseStartedAtMs ?? null,
              frozenAtMs: cancellingRunFrozenAt[liveDelta.runId] ?? null,
            }
          : undefined;

    return (
      <div
        data-testid="agent-live-delta-preview"
        style={{
          minHeight:
            liveThinkingExpanded && liveDeltaMinHeight > 0
              ? `${liveDeltaMinHeight}px`
              : undefined,
        }}
        className="flex flex-col w-full select-text"
      >
        <div
          ref={innerRef}
          className="flex-1 min-w-0 flex flex-col gap-2 select-text"
        >
          {!classifiedItems.some(
            (it) =>
              it.kind === "thinking" &&
              it.run_id === liveDelta.runId &&
              it.step_index === liveDelta.stepIndex
          ) && (
            <AgentThinkingCard
              status={liveDelta.thinkingStatus}
              thinkingText={liveDelta.thinkingText}
              startedAtMs={liveDelta.startedAtMs ?? activeRunStartedAtMs}
              durationMs={liveDelta.durationMs}
              outerActive={liveOuterActive}
              maxDurationMs={
                liveRunMeta && !liveRunMeta.isActive && liveRunMeta.durationMs > 0
                  ? liveRunMeta.durationMs
                  : undefined
              }
              outerWorkClock={liveOuterClock}
              onExpandedChange={(exp) => {
                setLiveThinkingExpanded(exp);
                if (!exp) setLiveDeltaMinHeight(0);
              }}
              embeddedInTurn={false}
              stepDetailMode={stepDetailMode}
            />
          )}
          {liveDelta.assistantText.trim().length > 0 && (
            <AgentMarkdownRenderer content={liveDelta.assistantText} streaming />
          )}
        </div>
      </div>
    );
  }

  if (!activeRunParked && !activeRunCancelling) {
    return (
      <div data-testid="agent-live-pending-thinking" className="w-full">
        <AgentThinkingCard
          status="thinking"
          startedAtMs={liveDelta?.startedAtMs ?? activeRunStartedAtMs}
          durationMs={null}
          outerActive={!activeRunParked && !activeRunCancelling}
        />
      </div>
    );
  }

  return null;
});

const EMPTY_EXPORTED_FILES: ReturnType<typeof exportedFilesByFinalReply> extends Map<
  number,
  infer V
>
  ? V
  : never[] = [];

interface MemoizedAssistantTurnRowProps {
  idx: number;
  text: string;
  runId: string;
  thinkingText?: string | null;
  showThinkingCard: boolean;
  thinkingDurationMs: number | null;
  showElapsedWithoutText: boolean;
  exportedFiles: typeof EMPTY_EXPORTED_FILES;
  onPreviewArtifact?: (file: typeof EMPTY_EXPORTED_FILES[number]) => void;
  isFinalReply: boolean;
  isRunning: boolean;
  onRetryTurn?: (runId: string) => void;
  onStopRun: () => void;
  usageTotal: AgentRunSummary["usage_total"] | null;
}

const MemoizedAssistantTurnRow = React.memo(function MemoizedAssistantTurnRow({
  idx,
  text,
  runId,
  thinkingText,
  showThinkingCard,
  thinkingDurationMs,
  showElapsedWithoutText,
  exportedFiles,
  onPreviewArtifact,
  isFinalReply,
  isRunning,
  onRetryTurn,
  onStopRun,
  usageTotal,
}: MemoizedAssistantTurnRowProps) {
  const handleRetry = useCallback(() => onRetryTurn?.(runId), [onRetryTurn, runId]);
  return (
    <div
      id={`eo-stream-item-${idx}`}
      className="group flex flex-col w-full select-text"
    >
      <div
        data-testid="agent-assistant-message"
        className="flex-1 min-w-0 flex flex-col gap-2 text-sm leading-[1.65] text-sp-text break-words select-text"
      >
        {showThinkingCard && (
          <AgentThinkingCard
            status="done"
            thinkingText={thinkingText}
            durationMs={thinkingDurationMs}
            showElapsedWithoutText={showElapsedWithoutText}
          />
        )}
        <AgentMarkdownRenderer content={text} />
        <AgentExportedFileResults files={exportedFiles} onPreviewArtifact={onPreviewArtifact} />
        {isFinalReply && (
          <AgentMessageActionBar
            role="assistant"
            content={text}
            turnIndex={idx}
            runId={runId}
            isRunning={isRunning}
            onRetryTurn={onRetryTurn ? handleRetry : undefined}
            onStopRun={onStopRun}
            usageTotal={usageTotal}
          />
        )}
      </div>
    </div>
  );
});

function terminalReplyText(item: StreamItem): string | null {
  return item.kind === "conclusion" ||
    (item.kind === "message" && item.role === "assistant")
    ? item.text
    : null;
}

export interface ParkedPauseInterval {
  startMs: number;
  endMs: number | null;
}

export interface ParkedClockEntry {
  pausedAccumMs: number;
  pauseStartedAtMs: number | null;
  intervals?: ParkedPauseInterval[];
}

const PARKED_CLOCK_CACHE_MAX = 128;
const parkedClockSessionCache = new Map<string, ParkedClockEntry>();

export function loadParkedClockCache(): Record<string, ParkedClockEntry> {
  const out: Record<string, ParkedClockEntry> = {};
  for (const [k, v] of parkedClockSessionCache.entries()) {
    out[k] = v;
  }
  return out;
}

export function saveParkedClockCache(ledger: Record<string, ParkedClockEntry>): void {
  for (const [k, v] of Object.entries(ledger)) {
    if (parkedClockSessionCache.has(k)) {
      parkedClockSessionCache.delete(k);
    }
    parkedClockSessionCache.set(k, v);
  }
  while (parkedClockSessionCache.size > PARKED_CLOCK_CACHE_MAX) {
    const oldest = parkedClockSessionCache.keys().next().value;
    if (oldest === undefined) break;
    parkedClockSessionCache.delete(oldest);
  }
}

export function clearParkedClockCache(): void {
  parkedClockSessionCache.clear();
}

/**
 * Compute closed pause duration overlapping `[segStartMs, segEndMs]` (or `[segStartMs, +Infinity)`
 * when `segEndMs === null` to exclude only already-closed pauses while active).
 */
export function computePausedOverlapMs(
  intervals: readonly ParkedPauseInterval[] | undefined,
  segStartMs: number | null,
  segEndMs: number | null
): number {
  if (!intervals || intervals.length === 0 || segStartMs === null || !Number.isFinite(segStartMs)) {
    return 0;
  }
  const hasEnd = segEndMs !== null && Number.isFinite(segEndMs);
  let total = 0;
  for (const iv of intervals) {
    if (!Number.isFinite(iv.startMs)) continue;
    // Skip still-open interval when calculating accumulated closed pause time.
    if (iv.endMs === null && !hasEnd) continue;
    const ivEnd = iv.endMs !== null ? iv.endMs : (segEndMs as number);
    const start = Math.max(iv.startMs, segStartMs);
    const end = hasEnd ? Math.min(ivEnd, segEndMs as number) : ivEnd;
    if (end > start) {
      total += end - start;
    }
  }
  return total;
}

/**
 * 统一对账所有 run 的挂起暂停区间：
 * 1. 凡是已离开 activeRunId（如取消变为 null、被新消息替换），或已在 runs 中落终态、
 *    或已被点击停止冻结的 run，若仍有未闭合的 pauseStartedAtMs，必须按终态/冻结/切换时刻结算到
 *    pausedAccumMs 并清零 pauseStartedAtMs，防止等待确认/问答的发呆时长在终止后被误算为工作时长。
 * 2. 仅对当前仍处于活跃且未终态/未冻结的 activeRunId 打开或闭合挂起区间。
 */
export function reconcileParkedClockLedger(
  prev: Record<string, ParkedClockEntry>,
  params: {
    activeRunId: string | null;
    activeRunParked: boolean;
    nowMs: number;
    terminalEndMsByRun?: ReadonlyMap<string, number>;
    frozenAtMsByRun?: Readonly<Record<string, number>>;
  }
): Record<string, ParkedClockEntry> {
  const { activeRunId, activeRunParked, nowMs, terminalEndMsByRun, frozenAtMsByRun } = params;
  let next: Record<string, ParkedClockEntry> | null = null;
  const ensureNext = () => {
    if (!next) next = { ...prev };
    return next;
  };

  for (const rid of Object.keys(prev)) {
    const entry = prev[rid];
    if (!entry || entry.pauseStartedAtMs === null) continue;
    const terminalEndMs = terminalEndMsByRun?.get(rid);
    const hasTerminalEnd =
      typeof terminalEndMs === "number" && Number.isFinite(terminalEndMs) && terminalEndMs > 0;
    const frozenMs = frozenAtMsByRun?.[rid];
    const hasFrozen =
      typeof frozenMs === "number" && Number.isFinite(frozenMs) && frozenMs > 0;
    if (rid === activeRunId && !hasTerminalEnd && !hasFrozen) continue;

    const closeAtMs = hasTerminalEnd ? terminalEndMs : hasFrozen ? frozenMs : nowMs;
    const delta = Math.max(0, closeAtMs - entry.pauseStartedAtMs);
    const prevIntervals = entry.intervals ?? [];
    const closedIntervals =
      prevIntervals.length > 0 && prevIntervals[prevIntervals.length - 1].endMs === null
        ? [
            ...prevIntervals.slice(0, -1),
            { startMs: prevIntervals[prevIntervals.length - 1].startMs, endMs: closeAtMs },
          ]
        : [...prevIntervals, { startMs: entry.pauseStartedAtMs, endMs: closeAtMs }];
    ensureNext()[rid] = {
      pausedAccumMs: entry.pausedAccumMs + delta,
      pauseStartedAtMs: null,
      intervals: closedIntervals,
    };
  }

  if (activeRunId) {
    const terminalEndMs = terminalEndMsByRun?.get(activeRunId);
    const hasTerminalEnd =
      typeof terminalEndMs === "number" && Number.isFinite(terminalEndMs) && terminalEndMs > 0;
    const frozenMs = frozenAtMsByRun?.[activeRunId];
    const hasFrozen =
      typeof frozenMs === "number" && Number.isFinite(frozenMs) && frozenMs > 0;
    if (!hasTerminalEnd && !hasFrozen) {
      const base = next ?? prev;
      const cur = base[activeRunId] ?? { pausedAccumMs: 0, pauseStartedAtMs: null, intervals: [] };
      const curIntervals = cur.intervals ?? [];
      if (activeRunParked) {
        if (cur.pauseStartedAtMs === null) {
          ensureNext()[activeRunId] = {
            pausedAccumMs: cur.pausedAccumMs,
            pauseStartedAtMs: nowMs,
            intervals: [...curIntervals, { startMs: nowMs, endMs: null }],
          };
        }
      } else if (cur.pauseStartedAtMs !== null) {
        const delta = Math.max(0, nowMs - cur.pauseStartedAtMs);
        const closedIntervals =
          curIntervals.length > 0 && curIntervals[curIntervals.length - 1].endMs === null
            ? [
                ...curIntervals.slice(0, -1),
                { startMs: curIntervals[curIntervals.length - 1].startMs, endMs: nowMs },
              ]
            : [...curIntervals, { startMs: cur.pauseStartedAtMs, endMs: nowMs }];
        ensureNext()[activeRunId] = {
          pausedAccumMs: cur.pausedAccumMs + delta,
          pauseStartedAtMs: null,
          intervals: closedIntervals,
        };
      }
    }
  }

  return next ?? prev;
}

export function DesktopAgentWorkbench({
  defaultDownloadDir = "",
  sourceNames,
  openSessionId = null,
  newChatNonce,
  workbenchAoi = null,
  aoiLabel,
  timeRange,
  sourceId,
  onUpdateWorkbenchAoi,
  onOpenDownloadCenter,
  onOpenSettings,
  onDrawRectRequest,
  onLocateAdminBoundary,
  onAgentChannelSelect,
  agentTasks = EMPTY_AGENT_TASKS,
  refreshAgentTasks,
  onTaskAction,
  onViewOnMap,
  onActiveSessionTitleChange,
  onActiveSessionChange,
  onAgentSearchSettled,
  onAgentSessionBatchSettled,
  onSessionCreatedSnapshot,
  onAgentSessionTruncated,
  batchTotalCount = null,
  focusBoundsRequest = null,
  onAgentActivityChange,
  onActivityChanged,
  onStopAllEvent,
  sidebarWidth: sidebarWidthProp,
  panelOpen,
  onPanelOpenChange,
  scenes = EMPTY_SCENES,
  rowStates = EMPTY_ROW_STATES,
  selectedSceneId = null,
  onSelectScene,
  checkedSceneIds = EMPTY_STRING_SET,
  onToggleCheckScene,
  onToggleCheckAll,
  onRowAction,
  creatingItemIds = EMPTY_STRING_SET,
  onDownloadChecked,
  downloadBusy = false,
  workingGeometry = null,
  geodataRasterOverlay = null,
  suppressReadinessCallout = false,
  batchId = null,
  sessionBatches,
  activeBatchFilter,
  clearedEventSeq = null,
  layersClearNonce = 0,
  onSelectBatchFilter,
  onOpenInMapWorkbench,
  onSyncWorkingAoi,
  pendingWorkbenchHandoff = null,
  onDismissWorkbenchHandoff,
  onCancelWorkbenchHandoff,
  onRestoreWorkbenchHandoff,
  onActivateWorkbenchHandoff,
  manualWorkbenchHandoffAvailability = null,
  onPullFromManualWorkbench,
  drawMode = "rect",
  drawActive = false,
  onDrawModeChange,
  onDrawActiveChange,
  onClearLayers,
  onRectDraw,
  onPolygonDraw,
  onPointDraw,
  mapLayerKey = "arcgisSatellite",
  onMapLayerChange,
  mapGlobeMode,
  onMapGlobeModeChange,
  mapTerrainEnabled,
  onMapTerrainEnabledChange,
  mapPlaceLabelMode,
  onMapPlaceLabelModeChange,
  mapWorldBoundaryEnabled,
  onMapWorldBoundaryEnabledChange,
  resizeSuspended = false,
  globeRuntimeLoader,
  globeImageLoader,
  tiandituToken = "",
  onOpenTileDownloadWorkbench,
  forcedSubscene = null,
}: DesktopAgentWorkbenchProps) {
  const { t, locale } = useI18n();
  // 1. 响应式布局宽度监听与面板状态
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerWidth : 1280
  );

  useEffect(() => {
    const handleResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, []);

  const [panelRequested, setPanelRequested] = useState<boolean>(false);
  const [panelIntent, setPanelIntent] = useState<PanelOpenIntent>(null);

  const [panelTransitionSource, setPanelTransitionSource] = useState<PanelTransitionSource>("button");
  const [panelClosingAnim, setPanelClosingAnim] = useState(false);
  const [dragPanelCollapsed, setDragPanelCollapsed] = useState(false);
  const [dragSnapTransition, setDragSnapTransition] = useState(false);
  const closePanelTimerRef = useRef<number | null>(null);
  const dragSnapTimerRef = useRef<number | null>(null);
  const dragCollapseStartedAtRef = useRef<number | null>(null);
  const suppressNextExpandClickRef = useRef(false);

  const cancelPendingPanelTimers = useCallback(() => {
    if (closePanelTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(closePanelTimerRef.current);
      closePanelTimerRef.current = null;
    }
    if (dragSnapTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(dragSnapTimerRef.current);
      dragSnapTimerRef.current = null;
    }
    dragCollapseStartedAtRef.current = null;
  }, []);

  useEffect(() => {
    cancelPendingPanelTimers();
    setPanelClosingAnim(false);
    if (panelOpen === false) {
      setDragPanelCollapsed(false);
      setPanelRequested(false);
      setPanelIntent(null);
    } else if (panelOpen === true) {
      setDragPanelCollapsed(false);
      setPanelRequested(true);
    }
  }, [panelOpen, cancelPendingPanelTimers]);

  const isPanelOpen = resolvePanelOpen({
    requested: panelOpen !== undefined ? panelOpen : panelRequested,
    viewportWidth,
    openIntent: panelIntent,
  });

  const handleClosePanel = useCallback((source: PanelTransitionSource = "button") => {
    const inFlightDragElapsed =
      source === "drag" && dragSnapTimerRef.current !== null && dragCollapseStartedAtRef.current !== null
        ? Math.max(0, PANEL_DRAG_TRANSITION_MS - (Date.now() - dragCollapseStartedAtRef.current))
        : 0;
    cancelPendingPanelTimers();
    setPanelTransitionSource(source);
    const durationMs = source === "drag" ? inFlightDragElapsed : PANEL_BUTTON_TRANSITION_MS;
    const isJsdom = typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent || "");
    if (typeof window === "undefined" || isJsdom || prefersReducedMotion() || durationMs <= 0) {
      setPanelClosingAnim(false);
      setDragPanelCollapsed(false);
      setPanelRequested(false);
      setPanelIntent(null);
      onPanelOpenChange?.(false);
      return;
    }
    setPanelClosingAnim(true);
    closePanelTimerRef.current = window.setTimeout(() => {
      closePanelTimerRef.current = null;
      setPanelClosingAnim(false);
      setDragPanelCollapsed(false);
      setPanelRequested(false);
      setPanelIntent(null);
      onPanelOpenChange?.(false);
    }, durationMs);
  }, [cancelPendingPanelTimers, onPanelOpenChange]);

  const handleOpenPanel = useCallback((source: PanelTransitionSource = "button") => {
    cancelPendingPanelTimers();
    setPanelTransitionSource(source);
    setPanelClosingAnim(false);
    setDragPanelCollapsed(false);
    setPanelRequested(true);
    setPanelIntent("map-view");
    onPanelOpenChange?.(true);
  }, [cancelPendingPanelTimers, onPanelOpenChange]);

  const panelMode = resolvePanelMode(viewportWidth);
  const defaultPanelWidth = panelWidth(viewportWidth);
  const [userPanelWidth, setUserPanelWidth] = useState<number | null>(() => readPersistedPanelWidth());
  const [isDraggingSeparator, setIsDraggingSeparator] = useState(false);
  const splitContainerRef = useRef<HTMLDivElement>(null);

  const effectivePanelWidth: number | null = useMemo(() => {
    if (defaultPanelWidth === null) return null;
    const desired = userPanelWidth ?? defaultPanelWidth;
    const container = splitContainerRef.current;
    const sidebar = sidebarWidthProp ?? (container
      ? (viewportWidth - container.clientWidth)
      : (typeof document !== "undefined" ? (document.querySelector(`nav[aria-label='${t("shell.nav.main")}']`)?.clientWidth || 0) : 0));
    return clampPanelWidth(desired, viewportWidth, sidebar);
  }, [defaultPanelWidth, userPanelWidth, viewportWidth, sidebarWidthProp, t]);

  // 侧栏变宽时面板先让位：effectivePanelWidth 在渲染时按实际侧栏宽度重新裁决，
  // 不回写用户设定的宽度，侧栏变窄后面板能恢复原宽度。

  // Re-clamp on window resize
  useEffect(() => {
    const handleResize = () => {
      const w = window.innerWidth;
      setViewportWidth(w);
        setUserPanelWidth((prev) => {
          if (prev === null) return null;
          const container = splitContainerRef.current;
          const sidebar = container
            ? (w - container.clientWidth)
            : (typeof document !== "undefined" ? (document.querySelector(`nav[aria-label='${t("shell.nav.main")}']`)?.clientWidth || 0) : 0);
          const clamped = clampPanelWidth(prev, w, sidebar);
          if (clamped !== prev) {
            writePersistedPanelWidth(clamped);
            return clamped;
          }
          return prev;
        });
      };
      window.addEventListener("resize", handleResize);
      return () => window.removeEventListener("resize", handleResize);
    }, [t]);

  const cleanupSeparatorDragRef = useRef<(() => void) | null>(null);
  const cleanupDockSeparatorDragRef = useRef<(() => void) | null>(null);

  useEffect(() => () => {
    cancelPendingPanelTimers();
    cleanupSeparatorDragRef.current?.();
    cleanupDockSeparatorDragRef.current?.();
  }, [cancelPendingPanelTimers]);

  const startUnifiedPanelDrag = (
    e: React.PointerEvent<HTMLElement>,
    opts: { startCollapsed: boolean }
  ) => {
    if (e.button !== 0) return;
    e.preventDefault();
    cancelPendingPanelTimers();
    cleanupSeparatorDragRef.current?.();
    const captureTarget = opts.startCollapsed ? (splitContainerRef.current ?? e.currentTarget) : e.currentTarget;
    const pointerId = e.pointerId;
    const prevBodyCursor = typeof document !== "undefined" ? document.body.style.cursor : "";
    const prevBodyUserSelect = typeof document !== "undefined" ? document.body.style.userSelect : "";
    if (typeof document !== "undefined") {
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";
    }
    try {
      captureTarget.setPointerCapture(pointerId);
    } catch {
      // ignore
    }

    const startX = e.clientX;
    const restoredW = effectivePanelWidth ?? defaultPanelWidth ?? 538;
    const initialW = opts.startCollapsed ? 0 : restoredW;
    const sidebar = splitContainerRef.current
      ? (window.innerWidth - splitContainerRef.current.clientWidth)
      : (typeof document !== "undefined" ? (document.querySelector(`nav[aria-label='${t("shell.nav.main")}']`)?.clientWidth || 0) : 0);

    let movedEnough = !opts.startCollapsed;
    let collapsedNow = opts.startCollapsed;
    let latestClampedWidth = restoredW;
    let cleanedUp = false;

    if (!opts.startCollapsed) {
      setIsDraggingSeparator(true);
      setPanelTransitionSource("drag");
      setDragPanelCollapsed(false);
      setDragSnapTransition(false);
    }

    const triggerSnapAnimation = () => {
      setPanelTransitionSource("drag");
      setDragSnapTransition(true);
      if (dragSnapTimerRef.current !== null && typeof window !== "undefined") {
        window.clearTimeout(dragSnapTimerRef.current);
      }
      if (typeof window !== "undefined") {
        dragSnapTimerRef.current = window.setTimeout(() => {
          dragSnapTimerRef.current = null;
          setDragSnapTransition(false);
        }, PANEL_DRAG_TRANSITION_MS);
      }
    };

    const onPointerMove = (ev: PointerEvent) => {
      const delta = startX - ev.clientX;
      if (!movedEnough) {
        if (Math.abs(delta) < 5) return;
        movedEnough = true;
        suppressNextExpandClickRef.current = true;
        setIsDraggingSeparator(true);
        setPanelTransitionSource("drag");
        setPanelClosingAnim(false);
        setDragPanelCollapsed(true);
        setPanelRequested(true);
        setPanelIntent("map-view");
        onPanelOpenChange?.(true);
      }

      const rawDesired = initialW + delta;
      const next = resolvePanelDragGesture({
        rawDesired,
        wasCollapsed: collapsedNow,
        viewportWidth: window.innerWidth,
        sidebarWidth: sidebar,
      });

      if (next.crossedThreshold) {
        dragCollapseStartedAtRef.current = next.collapsed ? Date.now() : null;
        triggerSnapAnimation();
      } else if (!next.collapsed) {
        dragCollapseStartedAtRef.current = null;
      }
      collapsedNow = next.collapsed;
      setDragPanelCollapsed(next.collapsed);

      if (!next.collapsed) {
        latestClampedWidth = next.displayWidth;
        setUserPanelWidth(next.displayWidth);
        if (rawDesired >= PANEL_MIN_WIDTH) {
          writePersistedPanelWidth(next.displayWidth);
        }
      }
    };

    const finishDrag = (updateState: boolean) => {
      if (cleanedUp) return;
      cleanedUp = true;
      if (cleanupSeparatorDragRef.current === teardownOnUnmount) {
        cleanupSeparatorDragRef.current = null;
      }
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onDragEnd);
      window.removeEventListener("pointercancel", onDragEnd);
      window.removeEventListener("blur", onDragEnd);
      captureTarget.removeEventListener("lostpointercapture", onDragEnd);
      if (typeof document !== "undefined") {
        document.body.style.cursor = prevBodyCursor;
        document.body.style.userSelect = prevBodyUserSelect;
      }
      try {
        if (typeof captureTarget.hasPointerCapture !== "function" || captureTarget.hasPointerCapture(pointerId)) {
          captureTarget.releasePointerCapture(pointerId);
        }
      } catch {
        // ignore
      }
      if (!updateState) return;
      setIsDraggingSeparator(false);
      setDragSnapTransition(false);

      // Collapsed handle tapped without dragging -> let click handler open with 260ms button motion
      if (opts.startCollapsed && !movedEnough) {
        suppressNextExpandClickRef.current = true;
        handleOpenPanel("button");
        return;
      }

      if (collapsedNow) {
        setUserPanelWidth(restoredW);
        writePersistedPanelWidth(restoredW);
        handleClosePanel("drag");
      } else {
        setDragPanelCollapsed(false);
        setUserPanelWidth(latestClampedWidth);
        writePersistedPanelWidth(latestClampedWidth);
      }
    };

    const onDragEnd = () => finishDrag(true);
    const teardownOnUnmount = () => finishDrag(false);
    cleanupSeparatorDragRef.current = teardownOnUnmount;

    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onDragEnd);
    window.addEventListener("pointercancel", onDragEnd);
    window.addEventListener("blur", onDragEnd);
    captureTarget.addEventListener("lostpointercapture", onDragEnd);
  };

  const handleSeparatorPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    startUnifiedPanelDrag(e, { startCollapsed: false });
  };

  const handleSeparatorKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const currentW = effectivePanelWidth ?? defaultPanelWidth ?? 538;
    const sidebar = splitContainerRef.current
      ? (viewportWidth - splitContainerRef.current.clientWidth)
      : (typeof document !== "undefined" ? (document.querySelector(`nav[aria-label='${t("shell.nav.main")}']`)?.clientWidth || 0) : 0);

    if (e.key === "ArrowLeft") {
      e.preventDefault();
      const desired = currentW + 16;
      const clamped = clampPanelWidth(desired, viewportWidth, sidebar);
      setUserPanelWidth(clamped);
      writePersistedPanelWidth(clamped);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      const desired = currentW - 16;
      const clamped = clampPanelWidth(desired, viewportWidth, sidebar);
      setUserPanelWidth(clamped);
      writePersistedPanelWidth(clamped);
    } else if (e.key === "Enter") {
      e.preventDefault();
      handleResetPanelWidth();
    }
  };

  const handleResetPanelWidth = () => {
    setUserPanelWidth(null);
    writePersistedPanelWidth(null);
  };
  const [panelTab, setPanelTab] = useState<PanelTab>(() => {
    if (typeof window !== "undefined" && import.meta.env.DEV) {
      if (window.location.hash.includes("tab=task")) return "task";
      if (window.location.hash.includes("tab=files")) return "files";
    }
    return "map";
  });
  const [filesPanelSelectedPath, setFilesPanelSelectedPath] = useState<string | null>(null);
  const [sessionScripts, setSessionScripts] = useState<ExecutableScriptArtifact[]>([]);
  const [filesPanelSelectedScriptId, setFilesPanelSelectedScriptId] = useState<string | null>(null);
  const [inlineCodeRunnerScript, setInlineCodeRunnerScript] = useState<InlineCodeRunnerScriptOverride | null>(null);
  const [lineageRefreshNonce, setLineageRefreshNonce] = useState(0);
  const [auxPaneTabs, setAuxPaneTabs] = useState<McpAuxPaneDescriptor[]>([]);

  const [hydratedBatchScenes, setHydratedBatchScenes] = useState<SceneRow[]>([]);
  const [hydratedBatchTotalCount, setHydratedBatchTotalCount] = useState<number | null>(null);
  const [localHydratedBatches, setLocalHydratedBatches] = useState<AgentSessionBatchEntry[]>([]);
  const [localBatchFilter, setLocalBatchFilter] = useState<"all" | string>("all");
  const [dockMode, setDockMode] = useState<"collapsed" | "split" | "full">(() => {
    if (typeof window !== "undefined" && import.meta.env.DEV && window.location.hash.includes("tab=results")) {
      return "full";
    }
    return "collapsed";
  });
  const [dockSplitRatio, setDockSplitRatio] = useState<number>(0.45);
  const [isDraggingDockSeparator, setIsDraggingDockSeparator] = useState(false);
  const [splitMapEditingVertices, setSplitMapEditingVertices] = useState(false);
  const [uncontrolledSplitGlobeMode, setUncontrolledSplitGlobeMode] = useState(false);
  const splitMapGlobeMode = mapGlobeMode ?? uncontrolledSplitGlobeMode;
  const handleSplitMapGlobeModeChange = useCallback(
    (enabled: boolean) => {
      if (mapGlobeMode === undefined) {
        setUncontrolledSplitGlobeMode(enabled);
      }
      onMapGlobeModeChange?.(enabled);
    },
    [mapGlobeMode, onMapGlobeModeChange]
  );
  const splitContainerColumnRef = useRef<HTMLDivElement | null>(null);

  const effectiveRawBatches =
    sessionBatches && sessionBatches.length > 0 ? sessionBatches : localHydratedBatches;
  const effectiveRequestedFilter = activeBatchFilter ?? localBatchFilter;
  const effectiveBatchCollection = useMemo(() => {
    const projected = projectAgentSessionBatchCollection(effectiveRawBatches, effectiveRequestedFilter);
    return filterBatchCollectionByAoi(projected, workbenchAoi);
  }, [effectiveRawBatches, effectiveRequestedFilter, workbenchAoi]);

  const filteredStandaloneScenes = useMemo(
    () => scenes.filter((s) => sceneIntersectsAoiBbox(s, workbenchAoi)),
    [scenes, workbenchAoi]
  );
  const filteredHydratedScenes = useMemo(
    () => hydratedBatchScenes.filter((s) => sceneIntersectsAoiBbox(s, workbenchAoi)),
    [hydratedBatchScenes, workbenchAoi]
  );

  const effectiveScenes =
    effectiveBatchCollection.batches.length > 0
      ? effectiveBatchCollection.scenes
      : filteredStandaloneScenes.length > 0
        ? filteredStandaloneScenes
        : filteredHydratedScenes;
  const effectiveBatchTotalCount =
    effectiveBatchCollection.batches.length > 0
      ? effectiveBatchCollection.totalCount
      : filteredStandaloneScenes.length !== scenes.length
        ? filteredStandaloneScenes.length
        : (batchTotalCount ?? hydratedBatchTotalCount);
  const composerTotalScenesCount = resolveAgentComposerTotalSceneCount({
    effectiveBatchTotalCount,
    effectiveScenesLength: effectiveScenes.length,
  });
  const workbenchHandoffLabel = useMemo(() => {
    if (!pendingWorkbenchHandoff) return null;
    const name = pendingWorkbenchHandoff.sourceLabel || t("agent.liveContext.currentResults");
    if (pendingWorkbenchHandoff.selectedSceneIds.length > 0) {
      return t("agent.liveContext.workbenchHandoffChipSelected", {
        name,
        count: pendingWorkbenchHandoff.totalCount,
        selected: pendingWorkbenchHandoff.selectedSceneIds.length,
      });
    }
    return t("agent.liveContext.workbenchHandoffChip", {
      name,
      count: pendingWorkbenchHandoff.totalCount,
    });
  }, [pendingWorkbenchHandoff, t]);
  const pendingWorkbenchHandoffRef = useRef(pendingWorkbenchHandoff);
  pendingWorkbenchHandoffRef.current = pendingWorkbenchHandoff;
  const effectiveRowStates =
    effectiveBatchCollection.batches.length > 0 ? effectiveBatchCollection.rowStates : rowStates;
  const effectiveActiveBatchId = effectiveBatchCollection.activeBatchId ?? batchId;
  const effectiveActiveResourceId = effectiveBatchCollection.activeResourceId ?? sourceId ?? null;

  const resolveBatchIdForScene = useCallback(
    (scene: SceneRow | null | undefined): string | null => {
      if (!scene) return effectiveActiveBatchId ?? null;
      for (const b of effectiveBatchCollection.batches) {
        if (b.scenes.some((s) => s.scene_id === scene.scene_id)) {
          return b.batchId;
        }
      }
      return effectiveActiveBatchId ?? null;
    },
    [effectiveActiveBatchId, effectiveBatchCollection.batches]
  );

  const selectedSceneBatchId = useMemo(() => {
    if (!selectedSceneId) return effectiveActiveBatchId;
    const found = effectiveScenes.find((s) => s.scene_id === selectedSceneId) ?? null;
    return resolveBatchIdForScene(found);
  }, [effectiveActiveBatchId, effectiveScenes, resolveBatchIdForScene, selectedSceneId]);

  const {
    mapPreviewEnabled,
    setMapPreviewEnabled,
    pinnedPreviewIds,
    pinnedPreviews,
    togglePinPreviewScene,
    handlePinnedPreviewError,
    hoveredSceneId,
    setHoveredSceneId,
    selectedSceneObj,
    hasMapPreviewAvailable,
    activePreviewTileLayer,
    activePreviewKey,
    selectedScenePreviewBbox,
    mapPreviewState,
    identityIndex,
    stackScenesFor,
    handleSceneSelectFromMap,
  } = useWorkbenchMapPreview({
    scenes: effectiveScenes,
    selectedSceneId,
    batchId: selectedSceneBatchId,
    onSelectScene,
    explicitToggleMode: true,
  });

  const {
    swipeLeftLayer,
    swipeRightLayer,
    swipePosition,
    setSwipePosition,
    clearSwipe,
  } = useSceneSwipeComparison({
    workingAoi: workbenchAoi,
    defaultBatchId: effectiveActiveBatchId,
    resolveBatchIdForScene,
  });

  const tasksById = useMemo(() => {
    const map = new Map<string, ApplicationTask>();
    for (const tk of agentTasks) {
      map.set(tk.task_id, tk);
    }
    return map;
  }, [agentTasks]);

  const [locateRequest, setLocateRequest] = useState<{ sceneId: string; seq: number } | null>(null);

  const [localFocusBoundsRequest, setLocalFocusBoundsRequest] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const focusNonceRef = useRef(0);
  const triggerFocusBounds = useCallback((bbox: Bbox | null | undefined) => {
    if (!isValidFiniteBbox(bbox)) {
      return;
    }
    focusNonceRef.current += 1;
    setLocalFocusBoundsRequest({ bbox, nonce: focusNonceRef.current });
  }, []);

  useEffect(() => {
    if (focusBoundsRequest) {
      focusNonceRef.current = Math.max(focusNonceRef.current + 1, focusBoundsRequest.nonce);
      setLocalFocusBoundsRequest({
        bbox: focusBoundsRequest.bbox,
        nonce: focusNonceRef.current,
      });
    }
  }, [focusBoundsRequest]);

  const openSplitPanel = useCallback(
    (tab: PanelTab = "map") => {
      if (tab === "results") {
        setPanelTab("map");
        setDockMode("full");
      } else {
        setPanelTab(tab);
        if (tab === "map" && dockMode === "full") {
          setDockMode("split");
        }
      }
      setDragPanelCollapsed(false);
      setPanelIntent("map-view");
      setPanelRequested(true);
      onPanelOpenChange?.(true);
      if (tab === "map" || tab === "results") {
        onViewOnMap?.();
      }
    },
    [dockMode, onPanelOpenChange, onViewOnMap]
  );

  const handlePreviewArtifact = useCallback(
    (file: (typeof EMPTY_EXPORTED_FILES)[number]) => {
      if (file.path) {
        setFilesPanelSelectedPath(file.path);
      }
      setFilesPanelSelectedScriptId(null);
      setPanelTab("files");
      setDragPanelCollapsed(false);
      setPanelIntent("file-preview");
      setPanelRequested(true);
      onPanelOpenChange?.(true);
    },
    [onPanelOpenChange]
  );



  const handleOpenAuxPane = useCallback(
    (descriptor: {
      connectorId: string;
      resourceUri: string;
      title: string;
      toolName?: string;
    }) => {
      const tabId = makeAuxPanelTabId(descriptor.connectorId, descriptor.resourceUri);
      setAuxPaneTabs((prev) =>
        openAuxPaneTab(prev, {
          id: tabId,
          connectorId: descriptor.connectorId,
          resourceUri: descriptor.resourceUri,
          title: descriptor.title,
          toolName: descriptor.toolName,
        })
      );
      setPanelTab(tabId);
      setDragPanelCollapsed(false);
      setPanelIntent("aux-pane");
      setPanelRequested(true);
      onPanelOpenChange?.(true);
    },
    [onPanelOpenChange]
  );

  const handleCloseAuxPane = useCallback(
    (tabId: AuxPanelTabId) => {
      const outcome = closeAuxPaneTab(auxPaneTabs, tabId, panelTab);
      setAuxPaneTabs(outcome.tabs);
      if (outcome.nextTab !== panelTab) {
        setPanelTab(outcome.nextTab);
      }
    },
    [auxPaneTabs, panelTab]
  );

  const handleDrawRectAction = useCallback(() => {
    setPanelTab("map");
    setPanelIntent("rect-draw");
    setPanelRequested(true);
    onPanelOpenChange?.(true);
    onDrawModeChange?.("rect");
    onDrawActiveChange?.(true);
    onDrawRectRequest?.();
  }, [onPanelOpenChange, onDrawModeChange, onDrawActiveChange, onDrawRectRequest]);

  // 2. 桥接与环境识别 (开发模式浏览器无原生桥接时回退为 null，安全进入 isFixtureMode)
  const bridge = useMemo(() => {
    try {
      return getDesktopShellBridge();
    } catch {
      return null;
    }
  }, []);
  const isRealDesktop = isTauriDesktopHost() && Boolean(bridge?.agent);
  const isFixtureMode =
    import.meta.env.DEV && Boolean(fixtureEventsFactory) && (!isRealDesktop || Boolean(forcedSubscene));

const SESSION_DRAFTS_STORAGE_KEY = "eostage.agent.sessionDrafts.v1";

function loadStoredSessionDraft(key: string): string {
  if (typeof window === "undefined" || !window.localStorage) return "";
  try {
    const raw = window.localStorage.getItem(SESSION_DRAFTS_STORAGE_KEY);
    if (!raw) return "";
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    return parsed && typeof parsed[key] === "string" ? (parsed[key] as string) : "";
  } catch {
    return "";
  }
}

function saveStoredSessionDraft(key: string, value: string): void {
  if (typeof window === "undefined" || !window.localStorage) return;
  try {
    const raw = window.localStorage.getItem(SESSION_DRAFTS_STORAGE_KEY);
    const parsed =
      raw && typeof JSON.parse(raw) === "object" && JSON.parse(raw) !== null
        ? (JSON.parse(raw) as Record<string, string>)
        : {};
    if (value) {
      parsed[key] = value;
    } else {
      delete parsed[key];
    }
    window.localStorage.setItem(SESSION_DRAFTS_STORAGE_KEY, JSON.stringify(parsed));
  } catch {
    // ignore storage quota errors
  }
}

  // 3. 会话列表状态（真实模式取自 bridge.agent.sessionsList）
  const [sessions, setSessions] = useState<AgentSessionSummary[]>([]);
  const lastProcessedWorkspaceSeqRef = useRef<number>(0);
  const liveDeltaStore = useMemo(() => createLiveDeltaStore(), []);
  useEffect(() => () => liveDeltaStore.dispose(), [liveDeltaStore]);
  const threadLedgerRef = useRef<ThreadStateLedger | null>(null);
  if (threadLedgerRef.current === null) {
    threadLedgerRef.current = new ThreadStateLedger();
  }
  const threadLedger = threadLedgerRef.current;
  const eventsRef = useRef<AgentStreamEvent[]>([]);
  const eventsSessionIdRef = useRef<string>("");
  const lastFencedSessionIdRef = useRef<string | null>(null);
  const authoritativeResetSessionRef = useRef<string | null>(null);
  const [retainedPartials, setRetainedPartials] = useState<
    Record<
      string,
      { sessionId: string; runId: string; text: string; reason: "cancelled" | "error" }
    >
  >({});
  const capturePartialStreamOnTerminal = useCallback(
    (
      targetSessionId: string,
      targetRunId: string,
      currentEvents: readonly AgentStreamEvent[],
      reason: "cancelled" | "error"
    ) => {
      if (!targetSessionId || !targetRunId) return;
      const snap = liveDeltaStore.getSnapshot();
      if (!snap || snap.runId !== targetRunId) return;
      const partialText = snap.assistantText;
      if (!partialText || !partialText.trim()) return;
      const hasPersistedAssistant = currentEvents.some((e) => {
        const p = (e.payload ?? {}) as Record<string, unknown>;
        if (p.run_id !== targetRunId) return false;
        return e.kind === "conclusion" || (e.kind === "message" && p.role === "assistant");
      });
      if (hasPersistedAssistant) return;
      setRetainedPartials((prev) => ({
        ...prev,
        [targetRunId]: {
          sessionId: targetSessionId,
          runId: targetRunId,
          text: partialText,
          reason,
        },
      }));
    },
    [liveDeltaStore]
  );
  const clearRetainedPartialsForSession = useCallback((targetSessionId: string) => {
    if (!targetSessionId) return;
    setRetainedPartials((prev) => {
      let changed = false;
      const next: typeof prev = {};
      for (const [key, entry] of Object.entries(prev)) {
        if (entry.sessionId === targetSessionId) {
          changed = true;
          continue;
        }
        next[key] = entry;
      }
      return changed ? next : prev;
    });
  }, []);
  // Active session whose history has finished loading; while it does not match
  // `activeSessionId`, events from a previous session must not replay as live.
  const loadedHistorySessionRef = useRef<string>("");
  const sessionDraftsRef = useRef<Record<string, string>>({});
  const [inputText, setInputTextState] = useState<string>(() =>
    loadStoredSessionDraft(openSessionId || "__new__")
  );

  // 活动会话：响应 openSessionId 切换与「新对话」nonce（各对话独立保存草稿，新建对话开启空白草稿），真正变化时上报上层
  const createdSessionPendingSendRef = useRef<string | null>(null);
  const closeActiveAcpSessionRef = useRef<() => Promise<void>>(() => Promise.resolve());
  const resolveResumeAdapterRef = useRef<
    (meta: { adapterId: AcpAdapterId; adapterLabel: string } | undefined) => AcpPickerAdapterItem | null
  >(() => null);
  const [composerAttachments, setComposerAttachments] = useState<ComposerAttachment[]>([]);
  const [attachmentError, setAttachmentError] = useState<string | null>(null);
  const [activeSessionId, setActiveSessionId, sessionGuard] = useAgentActiveSession({
    openSessionId,
    newChatNonce,
    onActiveSessionChange,
    onOpenSession: () => {
      if (openSessionId && openSessionId === activeSessionIdRef.current && isSyntheticAcpUiSessionId(openSessionId)) return;
      void closeActiveAcpSessionRef.current();
      setPendingSessionMode(null);
      liveDeltaStore.setImmediate(null);
      // A different session has its own seq space: reset both cursors and drop
      // the previous session's events before loadSessionHistory loads the new
      // history, so switching from a high-seq session never drops a low-seq
      // session's artifacts/live events, stale events from the previous session
      // never replay under the new activeSessionId, and switching into a
      // running multi-turn session never replays old turns as live events.
      cursorRef.current = 0;
      lastProcessedWorkspaceSeqRef.current = 0;
      loadedHistorySessionRef.current = "";
      eventsRef.current = [];
      eventsSessionIdRef.current = "";
      lastFencedSessionIdRef.current = null;
      pinDisengagedRef.current = false;
      userScrollIntentRef.current = false;
      programmaticScrollUntilRef.current = 0;
      setShouldAutoScroll(true);
      setShowScrollBottomBtn(false);
      setEvents([]);
      setRuns([]);
      setActiveRunId(null);
    },
    onNewChat: () => {
      void closeActiveAcpSessionRef.current();
      createdSessionPendingSendRef.current = null;
      cursorRef.current = 0;
      lastProcessedWorkspaceSeqRef.current = 0;
      loadedHistorySessionRef.current = "";
      eventsRef.current = [];
      eventsSessionIdRef.current = "";
      lastFencedSessionIdRef.current = null;
      pinDisengagedRef.current = false;
      userScrollIntentRef.current = false;
      programmaticScrollUntilRef.current = 0;
      setShouldAutoScroll(true);
      setShowScrollBottomBtn(false);
      sessionDraftsRef.current["__new__"] = "";
      saveStoredSessionDraft("__new__", "");
      setInputTextState("");
      setComposerAttachments([]);
      setAttachmentError(null);
      liveDeltaStore.setImmediate(null);
      setEvents([]);
      setRuns([]);
      setActiveRunId(null);
      setAutoCancelOutcomes({});
    },
  });
  const activeSessionIdRef = useRef(activeSessionId);
  activeSessionIdRef.current = activeSessionId;
  const prevLiveDeltaSessionIdRef = useRef(activeSessionId);
  useEffect(() => {
    if (prevLiveDeltaSessionIdRef.current !== activeSessionId) {
      prevLiveDeltaSessionIdRef.current = activeSessionId;
      liveDeltaStore.setImmediate(null);
      setAuxPaneTabs([]);
      setPanelTab((prev) => (isAuxPanelTab(prev) ? "map" : prev));
    }
  }, [activeSessionId, liveDeltaStore]);
  const [agentResultsSortState, setAgentResultsSortState] = useState<SortState | null>(null);
  const agentBatchResourceById = useMemo(() => {
    const map = new Map<string, string>();
    for (const b of effectiveBatchCollection.batches) {
      if (b.batchId && b.resourceId) {
        map.set(b.batchId, b.resourceId);
      }
    }
    return map;
  }, [effectiveBatchCollection.batches]);
  const agentSingleBatchResourceId = useMemo(() => {
    if (effectiveBatchCollection.activeFilter !== "all") {
      return (
        effectiveBatchCollection.batches.find(
          (b) => b.batchId === effectiveBatchCollection.activeFilter
        )?.resourceId ?? null
      );
    }
    return effectiveBatchCollection.batches.length === 1
      ? (effectiveBatchCollection.batches[0].resourceId ?? null)
      : null;
  }, [effectiveBatchCollection.activeFilter, effectiveBatchCollection.batches]);
  const agentActiveDomain = useMemo(
    () => (agentSingleBatchResourceId ? resolveResultListDomain(agentSingleBatchResourceId) : null),
    [agentSingleBatchResourceId]
  );
  const agentGroupingBatchId = useMemo(() => {
    if (
      effectiveBatchCollection.activeFilter !== "all" &&
      effectiveBatchCollection.batches.some(
        (b) => b.batchId === effectiveBatchCollection.activeFilter
      )
    ) {
      return agentBatchViewKey(activeSessionId, effectiveBatchCollection.activeFilter);
    }
    if (effectiveBatchCollection.batches.length === 1) {
      return agentBatchViewKey(activeSessionId, effectiveBatchCollection.batches[0].batchId);
    }
    if (effectiveBatchCollection.batches.length >= 2) {
      // Dedicated merged-tab key so the "全部" tab never collides with or clobbers
      // the latest single batch's grouping/collapse/sort/scroll state.
      return agentMergedBatchViewKey(activeSessionId);
    }
    return effectiveActiveBatchId
      ? agentBatchViewKey(activeSessionId, effectiveActiveBatchId)
      : null;
  }, [
    effectiveBatchCollection.activeFilter,
    effectiveBatchCollection.batches,
    effectiveActiveBatchId,
    activeSessionId,
  ]);
  const agentSortResetKey = `${activeSessionId || "draft"}:${newChatNonce ?? 0}::${agentActiveDomain ?? "mixed"}::${agentGroupingBatchId ?? ""}`;
  const prevAgentSortResetKeyRef = useRef<string | null>(null);
  useEffect(() => {
    if (prevAgentSortResetKeyRef.current !== agentSortResetKey) {
      prevAgentSortResetKeyRef.current = agentSortResetKey;
      const saved = agentGroupingBatchId
        ? peekResultBatchViewState(agentGroupingBatchId)
        : null;
      if (saved?.sortBy && saved?.sortDir) {
        setAgentResultsSortState({ key: saved.sortBy, dir: saved.sortDir });
      } else {
        setAgentResultsSortState(null);
      }
    }
  }, [agentSortResetKey, agentGroupingBatchId]);
  const agentGroupingCapabilities = useMemo(() => {
    if (agentSingleBatchResourceId) {
      const caps = resolveResultListCapabilities({
        resourceId: agentSingleBatchResourceId,
        scenes: effectiveScenes,
      });
      return {
        supportsStackGrouping: caps.supportsStackGrouping,
        supportsTrackGrouping: caps.supportsTrackGrouping,
      };
    }
    return resolveMixedGroupingCapabilities(effectiveScenes, (sc) => {
      const scBatchId = resolveBatchIdForScene(sc);
      return (
        (scBatchId ? agentBatchResourceById.get(scBatchId) : null) ??
        inferResourceIdFromSceneId(sc.scene_id)
      );
    });
  }, [agentSingleBatchResourceId, effectiveScenes, resolveBatchIdForScene, agentBatchResourceById]);
  const agentGrouping = useSceneResultGrouping({
    batchId: agentGroupingBatchId,
    scenes: effectiveScenes,
    supportsStackGrouping: agentGroupingCapabilities.supportsStackGrouping,
    supportsTrackGrouping: agentGroupingCapabilities.supportsTrackGrouping,
    visibilityResetKey: `${activeSessionId || "draft"}:${newChatNonce ?? 0}::${effectiveBatchCollection.activeFilter}::${effectiveActiveBatchId ?? ""}`,
    autoExpandSceneId: locateRequest?.sceneId ?? selectedSceneId ?? null,
    autoExpandSeq: locateRequest?.seq ?? 0,
  });
  const visibleAgentStackScenesFor = useCallback(
    (sceneId: string) => agentGrouping.filterVisibleStackScenes(stackScenesFor(sceneId)),
    [agentGrouping.filterVisibleStackScenes, stackScenesFor]
  );
  const prevOpenSessionIdRef = useRef<string | null>(openSessionId);
  useEffect(() => {
    if (openSessionId === prevOpenSessionIdRef.current) return;
    prevOpenSessionIdRef.current = openSessionId;
    if (openSessionId && openSessionId !== createdSessionPendingSendRef.current) {
      setComposerAttachments([]);
      setAttachmentError(null);
    }
  }, [openSessionId]);
  const [_loadingSessions, setLoadingSessions] = useState<boolean>(true);
  const [loadingSessionHistory, setLoadingSessionHistory] = useState<boolean>(false);
  const showSessionHistorySkeleton = useDelayedFlag(loadingSessionHistory);

  // 4. 事件流与游标
  const [events, setEvents] = useState<AgentStreamEvent[]>([]);
  eventsRef.current = events;
  const sessionHasImages = useMemo(() => events.some((event) => {
    if (event.kind !== "message") return false;
    const payload = event.payload as {
      role?: unknown;
      text?: unknown;
      context?: { attachments?: Array<{ kind?: unknown }> };
    };
    if (payload.role !== "user") return false;
    if (payload.context?.attachments?.some((attachment) => attachment.kind === "image") === true) {
      return true;
    }
    return typeof payload.text === "string"
      && payload.text.includes("[附带 ")
      && payload.text.includes(" 张图片，历史轮次仅保留文字]");
  }), [events]);
  const cursorRef = useRef<number>(0);
  const seenSearchCallIdsRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    const newCallIds = newlySettledSearchCallIds(events, seenSearchCallIdsRef.current);
    if (newCallIds.length === 0) return;
    for (const callId of newCallIds) {
      seenSearchCallIdsRef.current.add(callId);
    }
    if (!onAgentSearchSettled) return;
    for (const callId of newCallIds) {
      const resourceId = extractSearchResourceIdFromEvents(events, callId);
      onAgentSearchSettled({ resourceId });
    }
  }, [events, onAgentSearchSettled]);

  // 新到达的空间/检索/工作区同步事件：幂等自动展开右侧地图面板与同步画布状态
  const pendingSelectSceneRef = useRef<string | null>(null);
  const scenesLatestRef = useRef<SceneRow[]>(scenes);
  scenesLatestRef.current = scenes;

  useEffect(() => {
    if (!pendingSelectSceneRef.current || scenes.length === 0) return;
    const resolved = matchSceneIdFromList(pendingSelectSceneRef.current, scenes);
    if (resolved) {
      pendingSelectSceneRef.current = null;
      onSelectScene?.(resolved);
    }
  }, [scenes, onSelectScene]);

  useEffect(() => {
    if (events.length === 0) return;
    if (activeSessionId && loadedHistorySessionRef.current !== activeSessionId) return;
    let maxSeq = lastProcessedWorkspaceSeqRef.current;
    for (const ev of events) {
      if (typeof ev.seq !== "number" || ev.seq <= lastProcessedWorkspaceSeqRef.current) {
        continue;
      }
      if (ev.seq > maxSeq) maxSeq = ev.seq;
      const payload = (ev.payload || {}) as Record<string, any>;
      if (ev.kind === "tool_round" || ev.kind === "progress_card") {
        const toolId = String(payload.tool_id || "");
        const status = String(payload.status || "");
        if (
          toolId === "working_aoi_set" ||
          toolId === "search_start" ||
          toolId === "search_progress" ||
          toolId === "map_workspace_action"
        ) {
          openSplitPanel("map");
        }
        if (toolId === "working_aoi_set" && status === "done") {
          void onSyncWorkingAoi?.();
        }
      } else if (ev.kind === "plan_card") {
        if (
          payload.auto_executed === true &&
          Array.isArray(payload.steps) &&
          payload.steps.some(
            (st: any) =>
              st?.tool_id === "working_aoi_set" ||
              st?.tool_id === "search_start"
          )
        ) {
          openSplitPanel("map");
        }
      } else if (ev.kind === "workspace_sync") {
        const action = String(payload.action || "");
        if (action === "open_panel") {
          const rawTab = String(payload.tab || "map");
          const nextTab: PanelTab =
            rawTab === "results" ? "results" : rawTab === "task" || rawTab === "tasks" ? "task" : "map";
          openSplitPanel(nextTab);
        } else if (action === "aoi_changed") {
          openSplitPanel("map");
          void onSyncWorkingAoi?.();
          const rawBbox = payload.bbox;
          if (Array.isArray(rawBbox) && rawBbox.length >= 4) {
            const [west, south, east, north] = rawBbox.map(Number);
            triggerFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
          } else if (rawBbox && typeof rawBbox === "object") {
            const b = rawBbox as Record<string, unknown>;
            triggerFocusBounds({
              west: Number(b.west),
              south: Number(b.south),
              east: Number(b.east),
              north: Number(b.north),
              crs: "EPSG:4326",
            });
          }
        } else if (action === "search_updated") {
          openSplitPanel("map");
          const syncBatchId =
            typeof payload.batch_id === "string" && payload.batch_id.trim()
              ? payload.batch_id.trim()
              : null;
          const syncResourceId =
            typeof payload.resource_id === "string" && payload.resource_id.trim()
              ? payload.resource_id.trim()
              : null;
          const loadedCount =
            typeof payload.loaded_count === "number" ? payload.loaded_count : null;
          const totalCount =
            typeof payload.total_count === "number" ? payload.total_count : null;
          if (totalCount !== null) {
            setHydratedBatchTotalCount(totalCount);
          }
          if (onAgentSessionBatchSettled) {
            void onAgentSessionBatchSettled({
              sessionId: activeSessionId || null,
              batchId: syncBatchId,
              resourceId: syncResourceId,
              loadedCount,
              totalCount,
              selectThisBatch: true,
            });
          } else if (onAgentSearchSettled) {
            onAgentSearchSettled({ resourceId: syncResourceId });
          }
        } else if (action === "fit_bounds") {
          openSplitPanel("map");
          const rawBbox = payload.bbox;
          if (Array.isArray(rawBbox) && rawBbox.length >= 4) {
            const [west, south, east, north] = rawBbox.map(Number);
            triggerFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
          } else if (payload.target === "aoi") {
            void onSyncWorkingAoi?.();
            if (workbenchAoi) triggerFocusBounds(workbenchAoi);
          }
        } else if (action === "select_scene") {
          openSplitPanel("map");
          if (typeof payload.scene_id === "string" && payload.scene_id.trim().length > 0) {
            const rawScene = payload.scene_id.trim();
            const matched = matchSceneIdFromList(rawScene, scenesLatestRef.current);
            if (matched) {
              pendingSelectSceneRef.current = null;
              onSelectScene?.(matched);
            } else {
              pendingSelectSceneRef.current = rawScene;
              const targetResource = inferResourceIdFromSceneId(rawScene);
              if (targetResource && targetResource !== sourceId && onAgentSearchSettled) {
                onAgentSearchSettled({ resourceId: targetResource });
              } else {
                onSelectScene?.(rawScene);
              }
            }
          }
        } else if (action === "toggle_preview") {
          openSplitPanel("map");
          if (typeof payload.enabled === "boolean") {
            setMapPreviewEnabled(payload.enabled);
          }
        } else if (action === "set_basemap") {
          openSplitPanel("map");
          if (typeof payload.layer_key === "string" && payload.layer_key.trim().length > 0) {
            const validKey = normalizeAgentBasemapKey(payload.layer_key);
            if (validKey) {
              onMapLayerChange?.(validKey);
            }
          }
        } else if (action === "artifact_registered") {
          const artId =
            typeof payload.artifact_id === "string" ? payload.artifact_id.trim() : "";
          const targetSid =
            (typeof payload.session_id === "string" && payload.session_id.trim()) ||
            activeSessionId ||
            "";
          const autoFocus = payload.auto_focus !== false;
          const rawTab = String(payload.default_panel_tab || "map");
          const nextTab: PanelTab =
            rawTab === "results" ? "results" : rawTab === "task" || rawTab === "tasks" ? "task" : "map";
          if (autoFocus) {
            openSplitPanel(nextTab);
          }
          if (artId) {
            const targetWsId: MapWorkspaceId = targetSid ? `agent:${targetSid}` : "agent:draft";
            const payloadEventSeq =
              typeof payload.created_at_event_seq === "number" &&
              Number.isFinite(payload.created_at_event_seq) &&
              payload.created_at_event_seq > 0
                ? payload.created_at_event_seq
                : null;
            const eventSeq = payloadEventSeq ?? ev.seq;
            if (hasHydratedSessionArtifact(targetWsId, artId, eventSeq)) {
              continue;
            }
            const hydrateToken = sessionGuard.capture();
            const hydrateStreamEpoch = streamEpochRef.current;
            const reader = bridge?.agent?.readSessionArtifact;
            const fetchPromise: Promise<GeeArtifactRecord | null> =
              typeof reader === "function" && targetSid
                ? reader(targetSid, artId).then((res) => (res as unknown as GeeArtifactRecord) ?? null)
                : geeArtifactGet(artId).catch(() => null);
            void fetchPromise
              .then((artifact) => {
                if (!artifact || !artifact.artifact_id) return;
                if (streamEpochRef.current !== hydrateStreamEpoch) return;
                if (!sessionGuard.stillCurrent(hydrateToken)) return;
                if (hasHydratedSessionArtifact(targetWsId, artId, eventSeq)) return;
                const hasSwipePair = Boolean(
                  (artifact.before_tile_url_template || artifact.before_preview_data_url) &&
                    (artifact.after_tile_url_template || artifact.after_preview_data_url)
                );
                pushGeeArtifactToMap(
                  artifact,
                  hasSwipePair ? "swipe" : "single",
                  targetWsId,
                  { createdAtEventSeq: eventSeq, autoZoom: autoFocus }
                );
              })
              .catch(() => {
                // Non-fatal in fixture/offline replay without stored artifact JSON
              });
          }
        }
      }
    }
    lastProcessedWorkspaceSeqRef.current = maxSeq;
  }, [
    activeSessionId,
    events,
    onAgentSearchSettled,
    onAgentSessionBatchSettled,
    onMapLayerChange,
    onSelectScene,
    onSyncWorkingAoi,
    openSplitPanel,
    setMapPreviewEnabled,
    sourceId,
    triggerFocusBounds,
    workbenchAoi,
  ]);

  const autoHydratedHistoryBatchesRef = useRef<Set<string>>(new Set());
  const localClearedEventSeqRef = useRef<Map<string, number>>(new Map());
  const effectiveClearedEventSeq = Math.max(
    clearedEventSeq ?? 0,
    activeSessionId ? (localClearedEventSeqRef.current.get(activeSessionId) ?? 0) : 0
  );

  useEffect(() => {
    setHydratedBatchScenes([]);
    setHydratedBatchTotalCount(null);
    setLocalHydratedBatches([]);
    setLocalBatchFilter("all");
    setDockMode("collapsed");
    autoHydratedHistoryBatchesRef.current.clear();
    sentImageFallbackByRunRef.current.clear();
    loadingAttachmentKeysRef.current.clear();
    loadedAttachmentKeysOrderRef.current = [];
    setLoadedAttachmentsByKey({});
  }, [activeSessionId]);

  useEffect(() => {
    if (!layersClearNonce) return;
    boundaryPreviewSeqRef.current += 1;
    setAdminBoundaryPreview(null);
    setHydratedBatchScenes([]);
    setHydratedBatchTotalCount(null);
    setLocalHydratedBatches([]);
    setLocalBatchFilter("all");
    if (activeSessionId) {
      const maxSeq = events.reduce(
        (m, ev) => (typeof ev.seq === "number" && ev.seq > m ? ev.seq : m),
        0
      );
      if (maxSeq > 0) {
        localClearedEventSeqRef.current.set(activeSessionId, maxSeq);
      }
    }
  }, [layersClearNonce]); // eslint-disable-line react-hooks/exhaustive-deps

  // 历史多源会话自动补齐：扫描当前会话事件流中的全部非空检索批次（如 Sentinel-1 + Sentinel-2 + NISAR + Landsat），确保打开旧会话也能恢复全部数据源
  useEffect(() => {
    if (!activeSessionId || isFixtureMode || events.length === 0) return;
    const minSeq = Math.max(
      clearedEventSeq ?? 0,
      localClearedEventSeqRef.current.get(activeSessionId) ?? 0
    );
    const discovered = extractSessionBatchesFromEvents(events, minSeq);
    if (discovered.length === 0) return;
    const knownIds = new Set(effectiveBatchCollection.batches.map((b) => b.batchId));
    for (const item of discovered) {
      const key = `${activeSessionId}:${item.batchId}`;
      if (knownIds.has(item.batchId) || autoHydratedHistoryBatchesRef.current.has(key)) {
        continue;
      }
      autoHydratedHistoryBatchesRef.current.add(key);
      if (onAgentSessionBatchSettled) {
        void onAgentSessionBatchSettled({
          sessionId: activeSessionId,
          batchId: item.batchId,
          resourceId: item.resourceId,
          loadedCount: null,
          totalCount: item.totalCount,
          selectThisBatch: false,
        });
      } else {
        void getBatchPage(item.batchId, 0, 0, 250)
          .then((page) => {
            if (page.scenes.length === 0 && (page.total_count ?? 0) === 0) return;
            const nextRows = new Map<string, RowTaskState>();
            for (const r of page.rows) nextRows.set(r.item_id, r);
            setLocalHydratedBatches((prev) => {
              if (prev.some((b) => b.batchId === item.batchId)) return prev;
              return [
                ...prev,
                {
                  batchId: item.batchId,
                  resourceId: item.resourceId,
                  revision: 0,
                  scenes: page.scenes,
                  rowStates: nextRows,
                  totalCount: Math.max(page.total_count ?? 0, page.scenes.length),
                  updatedAtMs: Date.now(),
                },
              ];
            });
          })
          .catch(() => {});
      }
    }
  }, [
    activeSessionId,
    clearedEventSeq,
    effectiveBatchCollection.batches,
    events,
    isFixtureMode,
    onAgentSessionBatchSettled,
  ]);

  const agentMapWorkspaceId: MapWorkspaceId = activeSessionId
    ? `agent:${activeSessionId}`
    : "agent:draft";
  const agentUnifiedWorkspace = useUnifiedMapLayerWorkspace(agentMapWorkspaceId);
  const isAnalyticalUserLayer = useCallback((layer: (typeof agentUnifiedWorkspace.layersById)[string] | undefined) => {
    if (!layer || isEphemeralUnifiedLayer(layer)) return false;
    return (
      layer.origin === "local_file" ||
      layer.origin === "geo_compute" ||
      layer.origin === "open_science" ||
      layer.origin === "insar_product" ||
      layer.origin === "gee_cloud"
    );
  }, []);
  const agentAnalyticalLayerCount = agentUnifiedWorkspace.orderedLayerIds.filter((id) =>
    isAnalyticalUserLayer(agentUnifiedWorkspace.layersById[id]),
  ).length;
  const hasAgentAnalyticalLayers = agentAnalyticalLayerCount > 0;

  const fitScenesOrAoiBounds = useCallback(
    (poolScenes: readonly SceneRow[]) => {
      const bboxPool = poolScenes
        .map((s) => s.footprint_bbox)
        .filter((b): b is Bbox =>
          Boolean(b && [b.west, b.south, b.east, b.north].every(Number.isFinite))
        );
      if (bboxPool.length > 0) {
        let west = Infinity;
        let south = Infinity;
        let east = -Infinity;
        let north = -Infinity;
        for (const b of bboxPool) {
          west = Math.min(west, b.west);
          south = Math.min(south, b.south);
          east = Math.max(east, b.east);
          north = Math.max(north, b.north);
        }
        triggerFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
        return;
      }
      const ws = unifiedMapLayerStore.getWorkspaceSnapshot(agentMapWorkspaceId);
      const topLayerBbox = ws.orderedLayerIds
        .map((id) => ws.layersById[id])
        .filter((layer) => isAnalyticalUserLayer(layer))
        .map((layer) => layer?.bbox)
        .find((b) => Array.isArray(b) && b.length === 4 && b.every(Number.isFinite));
      if (topLayerBbox) {
        triggerFocusBounds({
          west: topLayerBbox[0],
          south: topLayerBbox[1],
          east: topLayerBbox[2],
          north: topLayerBbox[3],
          crs: "EPSG:4326",
        });
        return;
      }
      if (workbenchAoi) {
        triggerFocusBounds(workbenchAoi);
      }
    },
    [agentMapWorkspaceId, isAnalyticalUserLayer, triggerFocusBounds, workbenchAoi]
  );

  const handleSelectDatasetFilter = useCallback(
    (nextFilter: "all" | string) => {
      if (onSelectBatchFilter) {
        onSelectBatchFilter(nextFilter);
      } else {
        setLocalBatchFilter(nextFilter);
      }
      const nextProjected = projectAgentSessionBatchCollection(effectiveRawBatches, nextFilter);
      if (nextProjected.scenes.length > 0) {
        fitScenesOrAoiBounds(nextProjected.scenes);
      }
    },
    [effectiveRawBatches, fitScenesOrAoiBounds, onSelectBatchFilter]
  );

  const [expandedTurns, setExpandedTurns] = useState<Record<string, boolean>>({});
  const toggleTurnExpand = useCallback((turnKey: string, currentExpanded: boolean) => {
    setExpandedTurns((prev) => ({
      ...prev,
      [turnKey]: !currentExpanded,
    }));
  }, []);

  const [adminBoundaryPreview, setAdminBoundaryPreview] = useState<{
    geometry: Record<string, unknown>;
    bbox: Bbox;
    key: string;
    isBboxFallback?: boolean;
  } | null>(null);
  const boundaryPreviewSeqRef = useRef(0);
  const workingGeometryRef = useRef(workingGeometry);
  workingGeometryRef.current = workingGeometry;
  const workbenchAoiRef = useRef(workbenchAoi);
  workbenchAoiRef.current = workbenchAoi;

  useEffect(() => {
    boundaryPreviewSeqRef.current += 1;
    setAdminBoundaryPreview(null);
  }, [activeSessionId, workingGeometry, workbenchAoi]);

  const handleFocusScenesOnMap = useCallback(
    async (opts?: {
      itemIds?: string[];
      batchId?: string | null;
      bbox?: Bbox | null;
      preferGeeLayerZoom?: boolean;
    }) => {
      openSplitPanel("map");
      if (opts?.preferGeeLayerZoom) {
        if (opts.bbox) {
          triggerFocusBounds(opts.bbox);
          return;
        }
        const ws = unifiedMapLayerStore.getWorkspaceSnapshot(agentMapWorkspaceId);
        let targetBbox: [number, number, number, number] | null = null;
        for (const layerId of ws.orderedLayerIds) {
          const layer = ws.layersById[layerId];
          if (
            !layer ||
            (layer.origin !== "geo_compute" &&
              layer.origin !== "gee_cloud" &&
              layer.origin !== "local_file" &&
              layer.origin !== "open_science" &&
              layer.origin !== "insar_product")
          ) {
            continue;
          }
          if (layer.bbox && layer.bbox.length === 4 && layer.bbox.every(Number.isFinite)) {
            targetBbox = layer.bbox;
            break;
          }
        }
        if (!targetBbox && ws.viewportCommand?.bbox?.every(Number.isFinite)) {
          targetBbox = ws.viewportCommand.bbox;
        }
        if (targetBbox && targetBbox.every(Number.isFinite)) {
          triggerFocusBounds({
            west: targetBbox[0],
            south: targetBbox[1],
            east: targetBbox[2],
            north: targetBbox[3],
            crs: "EPSG:4326",
          });
          return;
        }
        if (workbenchAoi) {
          triggerFocusBounds(workbenchAoi);
        }
        return;
      }
      const targetIds = Array.isArray(opts?.itemIds)
        ? opts!.itemIds.filter((id): id is string => typeof id === "string" && id.trim().length > 0)
        : [];
      if (targetIds.length === 0) {
        // 查看整批结果时自动在地图下方展开同屏结果清单，消除切页割裂
        setDockMode("split");
      }

      if (opts?.batchId) {
        const known = effectiveBatchCollection.batches.find((b) => b.batchId === opts.batchId);
        if (known) {
          handleSelectDatasetFilter(opts.batchId);
          return;
        }
      }

      let candidateScenes =
        effectiveScenes.length > 0
          ? effectiveScenes
          : scenesLatestRef.current.length > 0
            ? scenesLatestRef.current
            : hydratedBatchScenes;
      let resolvedBatchId = opts?.batchId ?? effectiveActiveBatchId ?? null;
      let resolvedResourceId: string | null = effectiveActiveResourceId;
      if (!resolvedBatchId) {
        for (let i = events.length - 1; i >= 0; i--) {
          const ev = events[i];
          if (effectiveClearedEventSeq > 0 && typeof ev.seq === "number" && ev.seq <= effectiveClearedEventSeq) {
            break;
          }
          const p = (ev.payload || {}) as Record<string, any>;
          if (typeof p.batch_id === "string" && p.batch_id.trim()) {
            resolvedBatchId = p.batch_id.trim();
            if (typeof p.resource_id === "string" && p.resource_id.trim()) {
              resolvedResourceId = p.resource_id.trim();
            }
            break;
          }
          const snap = p.snapshot as Record<string, any> | undefined;
          if (snap && typeof snap.batch_id === "string" && snap.batch_id.trim()) {
            resolvedBatchId = snap.batch_id.trim();
            break;
          }
        }
      } else {
        for (let i = events.length - 1; i >= 0; i--) {
          const p = (events[i].payload || {}) as Record<string, any>;
          if (p.batch_id === resolvedBatchId && typeof p.resource_id === "string" && p.resource_id.trim()) {
            resolvedResourceId = p.resource_id.trim();
            break;
          }
        }
      }

      const switchingBatch = Boolean(opts?.batchId && opts.batchId !== effectiveActiveBatchId);
      if ((candidateScenes.length === 0 || switchingBatch) && resolvedBatchId && !isFixtureMode) {
        try {
          const page = await getBatchPage(resolvedBatchId, 0, 0, 250);
          if (page.scenes.length > 0) {
            candidateScenes = page.scenes;
            setHydratedBatchScenes(page.scenes);
            setHydratedBatchTotalCount(page.total_count ?? page.scenes.length);
            void onAgentSessionBatchSettled?.({
              sessionId: activeSessionId || null,
              batchId: resolvedBatchId,
              resourceId: resolvedResourceId,
              loadedCount: page.scenes.length,
              totalCount: page.total_count ?? page.scenes.length,
              selectThisBatch: Boolean(opts?.batchId),
            });
          }
        } catch {
          // ignore batch hydrate error and fall back to AOI bounds
        }
      }

      const matchedScenes: SceneRow[] = [];
      for (const rawId of targetIds) {
        const resolvedId = matchSceneIdFromList(rawId, candidateScenes);
        const found = resolvedId
          ? candidateScenes.find((s) => s.scene_id === resolvedId)
          : candidateScenes.find((s) => s.scene_id === rawId || s.product_key === rawId);
        if (found) matchedScenes.push(found);
      }
      if (matchedScenes.length > 0) {
        onSelectScene?.(matchedScenes[0].scene_id);
      }

      const bboxPool = (matchedScenes.length > 0 ? matchedScenes : candidateScenes)
        .map((s) => s.footprint_bbox)
        .filter((b): b is Bbox => Boolean(b && [b.west, b.south, b.east, b.north].every(Number.isFinite)));

      if (bboxPool.length > 0) {
        let west = Infinity;
        let south = Infinity;
        let east = -Infinity;
        let north = -Infinity;
        for (const b of bboxPool) {
          west = Math.min(west, b.west);
          south = Math.min(south, b.south);
          east = Math.max(east, b.east);
          north = Math.max(north, b.north);
        }
        triggerFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
        return;
      }
      if (opts?.bbox) {
        triggerFocusBounds(opts.bbox);
        return;
      }
      if (workbenchAoi) {
        triggerFocusBounds(workbenchAoi);
        return;
      }
      void onSyncWorkingAoi?.();
    },
    [
      activeSessionId,
      agentMapWorkspaceId,
      effectiveActiveBatchId,
      effectiveActiveResourceId,
      effectiveBatchCollection.batches,
      effectiveClearedEventSeq,
      effectiveScenes,
      events,
      handleSelectDatasetFilter,
      hydratedBatchScenes,
      isFixtureMode,
      onAgentSessionBatchSettled,
      onSelectScene,
      onSyncWorkingAoi,
      openSplitPanel,
      triggerFocusBounds,
      workbenchAoi,
    ]
  );

  // 点击工具步骤（尤其是 admin_boundary_search）的「定位地图」时：
  // 立即展开地图并用行政区候选 bbox/真实边界高亮预览，绝不篡改当前工作区 working_aoi
  const handleLocateToolRoundOnMap = useCallback(
    async (
      round: AgentToolRoundPayload,
      fallbackFocus: { itemIds: string[]; batchId: string | null }
    ) => {
      if (
        round.tool_id === "admin_boundary_search" &&
        Array.isArray(round.preview_bbox) &&
        round.preview_bbox.length === 4
      ) {
        const [west, south, east, north] = round.preview_bbox.map(Number);
        const previewBbox: Bbox = { west, south, east, north, crs: "EPSG:4326" };
        if (isValidFiniteBbox(previewBbox)) {
          openSplitPanel("map");
          // 若当前工作区已绑定同区域的真实多边形 AOI，直接聚焦真实黄色 AOI 并清除任何过期预览，
          // 绝不叠加粗糙矩形框或重复边界图层。
          if (
            isRealNonRectangularPolygon(workingGeometryRef.current) &&
            bboxesMatchClosely(previewBbox, workbenchAoiRef.current)
          ) {
            boundaryPreviewSeqRef.current += 1;
            setAdminBoundaryPreview(null);
            triggerFocusBounds(workbenchAoiRef.current);
            return;
          }
          triggerFocusBounds(previewBbox);
          const previewKey = `${round.call_id}:${round.preview_admin_code ?? ""}`;
          const reqSeq = ++boundaryPreviewSeqRef.current;
          const rawCode = round.preview_admin_code?.trim();
          const explicitObjectId = (
            round as { preview_provider_object_id?: string | null }
          ).preview_provider_object_id;
          const resolveTarget = normalizeBoundaryResolveTarget(
            rawCode,
            round.preview_provider,
            explicitObjectId
          );
          if (resolveTarget && !isFixtureMode) {
            try {
              const resolved = await resolveAdminBoundary({
                label: round.preview_display_name ?? rawCode ?? resolveTarget.providerObjectId,
                name: round.preview_display_name ?? rawCode ?? resolveTarget.providerObjectId,
                provider: resolveTarget.provider,
                provider_object_id: resolveTarget.providerObjectId,
                display_name: round.preview_display_name ?? undefined,
                bbox: previewBbox,
              });
              if (reqSeq !== boundaryPreviewSeqRef.current) return;
              const resolvedGeom =
                resolved && !("code" in resolved)
                  ? (resolved.geometry ?? resolved.geojson)
                  : null;
              if (
                resolved &&
                !("code" in resolved) &&
                resolvedGeom &&
                typeof resolvedGeom === "object"
              ) {
                const rb = resolved.bbox;
                const candidateResolvedBbox: Bbox | null =
                  rb && [rb.west, rb.south, rb.east, rb.north].every(Number.isFinite)
                    ? {
                        west: rb.west,
                        south: rb.south,
                        east: rb.east,
                        north: rb.north,
                        crs: rb.crs ?? "EPSG:4326",
                      }
                    : null;
                const resolvedBbox: Bbox = isValidFiniteBbox(candidateResolvedBbox)
                  ? candidateResolvedBbox
                  : previewBbox;
                // 异步返回后再次核对最新真实 AOI，防止粗检索框与精确包络容差未命中入口短路时叠加重复边界层
                if (
                  isRealNonRectangularPolygon(workingGeometryRef.current) &&
                  bboxesMatchClosely(resolvedBbox, workbenchAoiRef.current)
                ) {
                  setAdminBoundaryPreview(null);
                  triggerFocusBounds(workbenchAoiRef.current);
                  return;
                }
                setAdminBoundaryPreview({
                  geometry: resolvedGeom as Record<string, unknown>,
                  bbox: resolvedBbox,
                  key: previewKey,
                  isBboxFallback: false,
                });
                triggerFocusBounds(resolvedBbox);
                return;
              }
            } catch {
              // Fall through to subtle dashed bbox preview below when lookup fails
            }
          }
          if (reqSeq === boundaryPreviewSeqRef.current) {
            if (
              !(
                isRealNonRectangularPolygon(workingGeometryRef.current) &&
                bboxesMatchClosely(previewBbox, workbenchAoiRef.current)
              ) &&
              !bboxesMatchClosely(previewBbox, workbenchAoiRef.current)
            ) {
              setAdminBoundaryPreview({
                geometry: buildBboxPolygonGeometry(previewBbox),
                bbox: previewBbox,
                key: previewKey,
                isBboxFallback: true,
              });
            } else {
              setAdminBoundaryPreview(null);
            }
          }
          return;
        }
      }
      if (round.tool_id === "working_aoi_set") {
        boundaryPreviewSeqRef.current += 1;
        setAdminBoundaryPreview(null);
      }
      await handleFocusScenesOnMap(fallbackFocus);
    },
    [
      handleFocusScenesOnMap,
      isFixtureMode,
      openSplitPanel,
      triggerFocusBounds,
      workbenchAoi,
      workingGeometry,
    ]
  );

  // 5. 运行记录列表（Runs）与活动 Run
  const [runs, setRuns] = useState<AgentRunSummary[]>([]);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  // 用户点击「停止」后前端立即冻结该 run 的双层计时器，不等待后端 RPC 往返
  const [cancellingRunFrozenAt, setCancellingRunFrozenAt] = useState<Record<string, number>>({});
  // 挂起等待确认/问答的累计暂停时长账本（暂停外层读秒并从工作总时长中扣除发呆等待）
  const [parkedClockByRun, setParkedClockByRun] = useState<
    Record<string, ParkedClockEntry>
  >(() => loadParkedClockCache());
  const [submittingQuestionId, setSubmittingQuestionId] = useState<string | null>(null);
  const [revertTarget, setRevertTarget] = useState<{
    beforeSeq: number;
    originalText: string;
    attachments: WireAgentAttachment[];
  } | null>(null);
  const [composerFocusNonce, setComposerFocusNonce] = useState<number>(0);
  const streamEpochRef = useRef<number>(0);
  const [answeredQuestionByKey, setAnsweredQuestionByKey] = useState<
    Record<
      string,
      {
        value: string;
        values?: string[];
        label: string;
        passive: boolean;
        answers?: AgentQuestionAnswer[];
        status?: "answered" | "dismissed";
      }
    >
  >({});
  const [lastPromptByRunId, setLastPromptByRunId] = useState<Record<string, number>>({});
  const [fastPathByRunId, setFastPathByRunId] = useState<Record<string, string | null>>({});
  const fetchedLastPromptRunsRef = useRef<Set<string>>(new Set());

  // 每次切换会话时清空本地会话内问题卡片的临时选择映射与提交状态
  useEffect(() => {
    setAnsweredQuestionByKey({});
    setSubmittingQuestionId(null);
    setRevertTarget(null);
  }, [activeSessionId]);

  // 每次官方/Agent 对话轮次结束时，即时及延迟 1.5s 触发侧边栏 Credits 余额刷新，并使订阅渠道额度缓存失效
  const prevActiveRunIdRef = useRef<string | null>(null);
  useEffect(() => {
    const prev = prevActiveRunIdRef.current;
    prevActiveRunIdRef.current = activeRunId;
    if (prev && !activeRunId) {
      runThinkingStartedAtCache.delete(prev);
      invalidateSubscriptionQuotaCache();
      notifyEOStageAccountChanged();
      const timer = window.setTimeout(() => {
        notifyEOStageAccountChanged();
      }, 1500);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [activeRunId]);

  const latestUsageRun = useMemo(() => pickLatestUsageRun(runs), [runs]);
  const latestUsageRunId = latestUsageRun?.run_id ?? null;
  const latestUsageRoute = latestUsageRun?.model_route ?? null;

  useEffect(() => {
    if (!latestUsageRunId || isFixtureMode || !bridge?.agent?.runsOpen) return;
    if (fetchedLastPromptRunsRef.current.has(latestUsageRunId)) return;
    fetchedLastPromptRunsRef.current.add(latestUsageRunId);
    let cancelled = false;
    void bridge.agent
      .runsOpen(latestUsageRunId)
      .then((detail) => {
        if (cancelled || !detail || !Array.isArray((detail as { events?: unknown }).events)) return;
        const evs = (
          detail as { events: Array<{ kind?: string; payload?: Record<string, unknown> }> }
        ).events;
        let lastPrompt: number | null = null;
        for (let i = evs.length - 1; i >= 0; i--) {
          if (evs[i]?.kind !== "model_reply") continue;
          const u = evs[i]?.payload?.usage as
            | {
                prompt?: unknown;
                input_tokens?: unknown;
                cached?: unknown;
                cached_tokens?: unknown;
                cached_input_tokens?: unknown;
                cache_read_input_tokens?: unknown;
                prompt_cache_hit_tokens?: unknown;
                cache_creation?: unknown;
                cache_creation_input_tokens?: unknown;
              }
            | undefined;
          if (!u || typeof u !== "object") continue;
          const rawP =
            typeof u.prompt === "number" && Number.isFinite(u.prompt) && u.prompt > 0
              ? u.prompt
              : typeof u.input_tokens === "number" &&
                  Number.isFinite(u.input_tokens) &&
                  u.input_tokens > 0
                ? u.input_tokens
                : 0;
          const rawCached =
            typeof u.cached === "number" && Number.isFinite(u.cached) && u.cached >= 0
              ? u.cached
              : typeof u.cached_tokens === "number" &&
                  Number.isFinite(u.cached_tokens) &&
                  u.cached_tokens >= 0
                ? u.cached_tokens
                : typeof u.cached_input_tokens === "number" &&
                    Number.isFinite(u.cached_input_tokens) &&
                    u.cached_input_tokens >= 0
                  ? u.cached_input_tokens
                  : typeof u.cache_read_input_tokens === "number" &&
                      Number.isFinite(u.cache_read_input_tokens) &&
                      u.cache_read_input_tokens >= 0
                    ? u.cache_read_input_tokens
                    : typeof u.prompt_cache_hit_tokens === "number" &&
                        Number.isFinite(u.prompt_cache_hit_tokens) &&
                        u.prompt_cache_hit_tokens >= 0
                      ? u.prompt_cache_hit_tokens
                      : 0;
          const rawCreation =
            typeof u.cache_creation === "number" &&
            Number.isFinite(u.cache_creation) &&
            u.cache_creation >= 0
              ? u.cache_creation
              : typeof u.cache_creation_input_tokens === "number" &&
                  Number.isFinite(u.cache_creation_input_tokens) &&
                  u.cache_creation_input_tokens >= 0
                ? u.cache_creation_input_tokens
                : 0;
          const route = (latestUsageRoute ?? "").toLowerCase();
          const isAnth = rawCreation > 0 || route.startsWith("anthropic");
          const effectivePrompt =
            isAnth || rawCached > rawP
              ? rawP + rawCached + rawCreation
              : rawP + rawCreation;
          if (effectivePrompt > 0) {
            lastPrompt = effectivePrompt;
            break;
          }
        }
        let fastPath: string | null = null;
        for (let i = evs.length - 1; i >= 0; i--) {
          if (evs[i]?.kind !== "request") continue;
          fastPath =
            typeof evs[i]?.payload?.fast_path === "string"
              ? (evs[i]?.payload?.fast_path as string)
              : null;
          break;
        }
        if (lastPrompt !== null) {
          setLastPromptByRunId((prev) =>
            prev[latestUsageRunId] === lastPrompt
              ? prev
              : { ...prev, [latestUsageRunId]: lastPrompt }
          );
        }
        setFastPathByRunId((prev) =>
          prev[latestUsageRunId] === fastPath && latestUsageRunId in prev
            ? prev
            : { ...prev, [latestUsageRunId]: fastPath }
        );
      })
      .catch(() => {
        fetchedLastPromptRunsRef.current.delete(latestUsageRunId);
      });
    return () => {
      cancelled = true;
    };
  }, [latestUsageRunId, latestUsageRoute, isFixtureMode, bridge]);

  const calibratedContextRuns = useMemo(
    () =>
      runs.map((r) => {
        const lastPrompt = lastPromptByRunId[r.run_id];
        const hasLastPrompt = typeof lastPrompt === "number" && Boolean(r.usage_total);
        const hasFastPath = Object.prototype.hasOwnProperty.call(fastPathByRunId, r.run_id);
        if (!hasLastPrompt && !hasFastPath) return r;
        return {
          ...r,
          ...(hasLastPrompt && r.usage_total
            ? { usage_total: { ...r.usage_total, last_prompt: lastPrompt } }
            : {}),
          ...(hasFastPath ? { fast_path: fastPathByRunId[r.run_id] } : {}),
        };
      }),
    [runs, lastPromptByRunId, fastPathByRunId]
  );

  // hasActiveLiveDelta 与 liveDeltaMinHeight 重置已下沉至叶子流式组件，避免顶层工作台在每个 chunk 重渲染

  // 5a. 本对话的工作（任务与成果）：会话切换、运行列表更新（运行结束）与任务轮询时刷新
  const [sessionWork, setSessionWork] = useState<AgentWorkItem[] | null>(null);
  const [showOnboardingCallout, setShowOnboardingCallout] = useState<boolean>(() => {
    try {
      return typeof window !== "undefined"
        ? window.localStorage.getItem("eostage.onboarding.calloutDismissed") !== "1"
        : true;
    } catch {
      return true;
    }
  });
  const [dontNotifyAgain, setDontNotifyAgain] = useState<boolean>(false);
  const [missingDataAccounts, setMissingDataAccounts] = useState<string[]>([]);
  const [credentialStatusLoaded, setCredentialStatusLoaded] = useState<boolean>(false);

  const refreshDataAccountReadiness = useCallback(async () => {
    try {
      const status = await getCredentialStatus();
      const isConfigured = (val?: string | null) =>
        Boolean(val && val !== "none" && val !== "unavailable");
      const missing: string[] = [];
      if (!isConfigured(status.cdse)) missing.push("Copernicus CDSE");
      if (!isConfigured(status.earthdata)) missing.push("NASA Earthdata");
      if (!isConfigured(status.usgs)) missing.push("USGS");
      setMissingDataAccounts(missing);
    } catch {
      // 保守降级：查询异常时不误报缺失
      setMissingDataAccounts([]);
    } finally {
      setCredentialStatusLoaded(true);
    }
  }, []);

  useEffect(() => {
    void refreshDataAccountReadiness();
    if (typeof window === "undefined") return;
    const onRefresh = () => {
      void refreshDataAccountReadiness();
    };
    window.addEventListener("focus", onRefresh);
    window.addEventListener("eostage:credentials-changed", onRefresh);
    window.addEventListener("eostage:account-auth-invalidated", onRefresh);
    return () => {
      window.removeEventListener("focus", onRefresh);
      window.removeEventListener("eostage:credentials-changed", onRefresh);
      window.removeEventListener("eostage:account-auth-invalidated", onRefresh);
    };
  }, [refreshDataAccountReadiness]);

  const dismissOnboardingCallout = useCallback(
    (persist: boolean) => {
      setShowOnboardingCallout(false);
      if (persist) {
        try {
          if (typeof window !== "undefined") {
            window.localStorage.setItem("eostage.onboarding.calloutDismissed", "1");
          }
        } catch {
          // ignore
        }
      }
    },
    []
  );
  const sessionTaskCount = createdTaskCount(sessionWork);
  useEffect(() => {
    const agent = bridge?.agent;
    if (!activeSessionId || isSyntheticAcpUiSessionId(activeSessionId)) {
      setSessionWork(null);
      return;
    }
    if (isFixtureMode) {
      if (runs.length === 0) {
        setSessionWork(null);
      } else {
        setSessionWork(
          runs.map((run, idx) => ({
            run,
            request:
              idx === 0
                ? "检索大同盆地试验区 2024 年 4 月的 Sentinel-1 升轨数据并准备下载"
                : "补充检索茂县叠溪镇 Sentinel-1 SLC 干涉数据",
            plan_ids: idx === 0 ? ["fixture-plan-01"] : [],
            created_task_ids: idx === 0 && agentTasks.length > 0 ? [agentTasks[0].task_id] : [],
          }))
        );
      }
      return;
    }
    if (!agent?.sessionWork) {
      setSessionWork(null);
      return;
    }
    let stale = false;
    agent.sessionWork(activeSessionId).then(
      (items) => { if (!stale) setSessionWork(items); },
      () => { /* 保留上次结果 */ },
    );
    return () => { stale = true; };
  }, [activeSessionId, bridge?.agent, isFixtureMode, runs, agentTasks]);

  // 5b. 自动执行取消结果文案映射（plan_id -> outcomeText）
  const [autoCancelOutcomes, setAutoCancelOutcomes] = useState<
    Record<string, string>
  >({});
  useEffect(() => {
    setAutoCancelOutcomes({});
  }, [activeSessionId]);

  // 上报当前活动运行与 Agent 建任务
  useEffect(() => {
    if (!onAgentActivityChange) return;
    const liveRunIds = activeRunId ? [activeRunId] : [];
    const agentTaskIds = agentCreatedTaskIds(events);
    onAgentActivityChange({ liveRunIds, agentTaskIds });
  }, [activeRunId, events, onAgentActivityChange]);

  // 通知上层重读活动状态 (C1 规则 12)
  useAgentActivityNotifier({
    sessionId: activeSessionId,
    activeRunId,
    events,
    onActivityChanged,
  });

  // 新收到的 stop_all 事件上报给上层
  const lastProcessedStopAllSeqRef = useRef<number>(-1);
  useEffect(() => {
    lastProcessedStopAllSeqRef.current = -1;
  }, [activeSessionId]);

  useEffect(() => {
    if (!onStopAllEvent || !activeSessionId) return;
    for (const ev of events) {
      if (ev.kind === "stop_all" && ev.seq > lastProcessedStopAllSeqRef.current) {
        lastProcessedStopAllSeqRef.current = ev.seq;
        onStopAllEvent(
          activeSessionId,
          ev.seq,
          ev.payload as unknown as AgentStopAllResult
        );
      }
    }
  }, [events, activeSessionId, onStopAllEvent]);
  const [channels, setChannels] = useState<AgentChannelView[]>([]);
  const [channelReadiness, setChannelReadiness] = useState<ChannelReadinessResult>({
    ready: false,
    disabled: true,
    reason_zh: t("agent.channels.checking"),
  });

  // 7. 矢量文件导入忙态与错误状态
  const [vectorBusy, setVectorBusy] = useState<boolean>(false);
  const [vectorError, setVectorError] = useState<string | null>(null);
  const [pendingVectorPreview, setPendingVectorPreview] = useState<{
    fileName: string;
    preview: AoiPreviewOk;
    sessionId: string | null;
    generation: number;
  } | null>(null);
  const vectorImportGenerationRef = useRef(0);
  const vectorContextKeyRef = useRef(`${activeSessionId ?? ""}:${newChatNonce ?? 0}`);
  vectorContextKeyRef.current = `${activeSessionId ?? ""}:${newChatNonce ?? 0}`;

  useEffect(() => {
    vectorImportGenerationRef.current += 1;
    setPendingVectorPreview(null);
    setVectorBusy(false);
    setVectorError(null);
  }, [activeSessionId, newChatNonce]);

  const isCurrentVectorImport = useCallback((sessionId: string | null, generation: number) => (
    generation === vectorImportGenerationRef.current
    && sessionId === (activeSessionIdRef.current || null)
    && vectorContextKeyRef.current === `${activeSessionIdRef.current ?? ""}:${newChatNonce ?? 0}`
  ), [newChatNonce]);

  // 8. 折叠组与卡片状态（联动独立设置入口「工作步骤显示」：stepDetailMode + collapseTiming + foldedReplies）
  const [workStepsPrefs, setWorkStepsPrefsState] = useState<WorkStepsPrefs>(
    () => getWorkStepsPrefs()
  );
  const { stepDetailMode, collapseTiming, foldedReplies } = workStepsPrefs;
  useEffect(() => {
    return subscribeWorkStepsPrefs((prefs) => {
      setWorkStepsPrefsState((prev) => {
        if (
          prev.stepDetailMode !== prefs.stepDetailMode ||
          prev.collapseTiming !== prefs.collapseTiming
        ) {
          setExpandedGroups({});
        }
        return prefs;
      });
    });
  }, []);

  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>({});
  const toggleGroupExpand = (groupKey: string, currentExpanded?: boolean) => {
    setExpandedGroups((prev) => ({
      ...prev,
      [groupKey]: currentExpanded !== undefined ? !currentExpanded : !prev[groupKey],
    }));
  };

  const [expandedEvidences, setExpandedEvidences] = useState<Record<string, boolean>>({});
  const toggleEvidenceExpand = (runId: string) => {
    setExpandedEvidences((prev) => ({
      ...prev,
      [runId]: !prev[runId],
    }));
  };

  // 9. 输入框状态（按会话隔离独立草稿）、排队/立即引导模式与输入法合成防护 (基线 4b-1)
  const activeDraftKey = activeSessionId || "__new__";
  const setInputText = useCallback(
    (updater: string | ((prev: string) => string)) => {
      setInputTextState((prev) => {
        const next = typeof updater === "function" ? updater(prev) : updater;
        sessionDraftsRef.current[activeDraftKey] = next;
        saveStoredSessionDraft(activeDraftKey, next);
        return next;
      });
    },
    [activeDraftKey]
  );
  const modelSelectionRef = useRef<AgentModelSelection | null>(readSessionModelSelection(null));
  const [modelSelectionVersion, setModelSelectionVersion] = useState(0);
  const [acpAdapters, setAcpAdapters] = useState<AcpPickerAdapterItem[]>([]);
  const [selectedAcpAdapter, setSelectedAcpAdapter] = useState<AcpPickerAdapterItem | null>(null);
  const [sessionTrackMeta, setSessionTrackMeta] = useState<AgentExecutionTrack>("native_harness");
  const [sessionTrackAdapterKey, setSessionTrackAdapterKey] = useState<string | null>(null);
  const [acpModels, setAcpModels] = useState<{
    currentModelId: string | null;
    availableModels: AcpModelInfo[];
    switching: boolean;
  }>({ currentModelId: null, availableModels: [], switching: false });
  const [acpQuestions, setAcpQuestions] = useState<
    Array<{
      event: AcpQuestionEvent;
      status: "pending" | "answered" | "cancelled";
      summaryText?: string;
      submitting?: boolean;
      errorMessage?: string | null;
    }>
  >([]);
  const [acpHistoryItems, setAcpHistoryItems] = useState<AcpHistorySessionMetadata[]>([]);
  const [acpHistoryLoading, setAcpHistoryLoading] = useState(false);
  const [acpResumingHistoryId, setAcpResumingHistoryId] = useState<string | null>(null);
  const [acpDeletingHistoryId, setAcpDeletingHistoryId] = useState<string | null>(null);
  const [acpReadOnlyNotice, setAcpReadOnlyNotice] = useState<{
    reason?: string;
    adapterId: AcpAdapterId;
    adapterLabel: string;
  } | null>(null);
  const activeAcpSessionIdRef = useRef<string | null>(null);
  const activeAcpUnlistenersRef = useRef<AcpUnlistenFn[]>([]);
  const activeAcpSeqRef = useRef<number>(1);
  const activeAcpNormStateRef = useRef<AcpStreamNormalizationState | null>(null);
  const acpLifecycleEpochRef = useRef<number>(0);
  const acpResumingRef = useRef<boolean>(false);

  const cancelPendingAcpQuestions = useCallback(() => {
    setAcpQuestions((prev) =>
      prev.some((q) => q.status === "pending")
        ? prev.map((q) =>
            q.status === "pending"
              ? {
                  ...q,
                  status: "cancelled",
                  summaryText: t("agent.acp.questionCancelled"),
                  submitting: false,
                  errorMessage: null,
                }
              : q
          )
        : prev
    );
  }, [t]);

  const cleanupAcpListeners = useCallback(() => {
    const unlisteners = activeAcpUnlistenersRef.current;
    activeAcpUnlistenersRef.current = [];
    for (const unlisten of unlisteners) {
      try {
        unlisten();
      } catch {
        /* ignore cleanup errors */
      }
    }
  }, []);

  const closeActiveAcpSession = useCallback(async () => {
    acpLifecycleEpochRef.current += 1;
    cleanupAcpListeners();
    const sid = activeAcpSessionIdRef.current;
    activeAcpSessionIdRef.current = null;
    activeAcpNormStateRef.current = null;
    if (activeRunIdRef.current?.startsWith("acp-run-")) {
      activeRunIdRef.current = null;
      setActiveRunId(null);
      liveDeltaStore.setImmediate(null);
    }
    setAcpModels({ currentModelId: null, availableModels: [], switching: false });
    setAcpQuestions([]);
    setAcpReadOnlyNotice(null);
    if (sid) {
      try {
        await acpSessionClose({ sessionId: sid });
      } catch {
        /* best effort cleanup */
      }
    }
  }, [cleanupAcpListeners, liveDeltaStore]);
  closeActiveAcpSessionRef.current = closeActiveAcpSession;

  useEffect(() => {
    if (isFixtureMode || !isRealDesktop) return;
    let cancelled = false;
    const refreshAcp = () => {
      void acpDiscoverAdapters()
        .then((list) => {
          if (cancelled) return;
          setAcpAdapters(buildAcpPickerAdapters(list, loadAcpSettingsConfig()));
        })
        .catch(() => {
          if (!cancelled) setAcpAdapters([]);
        });
    };
    refreshAcp();
    const unsub = subscribeAcpConfigChanged(refreshAcp);
    return () => {
      cancelled = true;
      unsub();
    };
  }, [isFixtureMode, isRealDesktop]);

  useEffect(() => {
    return () => {
      void closeActiveAcpSession();
    };
  }, [closeActiveAcpSession]);
  const [modelStale, setModelStale] = useState(false);
  // Preference revision keeps composer health and the send boundary in sync with
  // the picker's enabled projection when models are disabled in settings.
  const [modelEnabledRevision, setModelEnabledRevision] = useState(0);
  useEffect(() => {
    const onPreferencesChanged = () => setModelEnabledRevision((v) => v + 1);
    window.addEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, onPreferencesChanged);
    return () => window.removeEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, onPreferencesChanged);
  }, []);
  // The same enabled channel/model projection the picker uses: disabled
  // providers/models must make a remembered choice stale here too.
  const enabledModelChannels = useMemo(() => {
    const disabledProviders = loadDisabledProviders();
    const disabledModelsByChannel: Record<string, Record<string, boolean>> = {};
    for (const ch of channels) {
      disabledModelsByChannel[ch.id] = loadDisabledChannelModels(ch.id);
    }
    return filterEnabledChannelGroups(channels, disabledProviders, disabledModelsByChannel).map((group) => ({
      ...group.channel,
      model: group.models.some((m) => m.id === group.channel.model)
        ? group.channel.model
        : group.models[0].id,
      models: group.models,
    }));
  }, [channels, modelEnabledRevision]);
  const hasImageAttachments = sessionHasImages || composerAttachments.some(
    (attachment) => attachment.kind === "image",
  );
  const handleModelSelectionChange = useCallback(
    (selection: AgentModelSelection | null) => {
      modelSelectionRef.current = selection;
      // Restoring a conversation's own persisted choice is not an explicit
      // choice: storage (and the global default) stays untouched.
      const remembered = readSessionModelSelection(activeSessionId);
      const isRestored =
        remembered?.channel_id === selection?.channel_id &&
        remembered?.model_id === selection?.model_id &&
        (remembered?.reasoning_level ?? null) === (selection?.reasoning_level ?? null);
      if (isRestored) {
        setModelSelectionVersion((v) => v + 1);
        return;
      }
      // A conversation with no own entry receiving its resolved backend default
      // (picker "none" hydration) is a restore, not an explicit choice: keep
      // storage — and the global default — untouched.
      if (!remembered && selection) {
        const resolvedDefault = resolveEffectiveModelSelection(enabledModelChannels, null, {
          preferVision: hasImageAttachments,
        });
        if (
          resolvedDefault &&
          selection.channel_id === resolvedDefault.channel_id &&
          selection.model_id === resolvedDefault.model_id
        ) {
          setModelSelectionVersion((v) => v + 1);
          return;
        }
      }
      saveSessionModelSelection(activeSessionId, selection);
      setModelSelectionVersion((v) => v + 1);
    },
    [activeSessionId]
  );
  useEffect(() => {
    const health = resolveSelectionHealth(enabledModelChannels, modelSelectionRef.current, {
      preferVision: hasImageAttachments,
    });
    setModelStale(health.status === "stale");
  }, [enabledModelChannels, modelSelectionVersion, activeSessionId, hasImageAttachments]);
  const [loadedAttachmentsByKey, setLoadedAttachmentsByKey] = useState<
    Record<string, string | "failed">
  >({});
  const loadedAttachmentsByKeyRef = useRef(loadedAttachmentsByKey);
  loadedAttachmentsByKeyRef.current = loadedAttachmentsByKey;
  const loadedAttachmentKeysOrderRef = useRef<string[]>([]);
  const loadingAttachmentKeysRef = useRef<Set<string>>(new Set());
  const sentImageFallbackByRunRef = useRef<Map<string, string>>(new Map());
  const [messageLightbox, setMessageLightbox] = useState<{
    images: LightboxImageItem[];
    initialIndex: number;
  } | null>(null);
  const composerAttachmentsRef = useRef<ComposerAttachment[]>([]);
  composerAttachmentsRef.current = composerAttachments;

  const handleAddComposerAttachments = useCallback(async (files: File[]) => {
    if (files.length === 0) return;
    setAttachmentError(null);
    const currentCount = composerAttachmentsRef.current.length;
    const remainingSlots = Math.max(0, MAX_COMPOSER_ATTACHMENTS - currentCount);
    if (remainingSlots <= 0) {
      setAttachmentError(t("agent.composer.maxAttachmentsError", { max: MAX_COMPOSER_ATTACHMENTS }));
      return;
    }
    let firstError: string | null =
      files.length > remainingSlots
        ? t("agent.composer.maxAttachmentsTruncatedError", {
            max: MAX_COMPOSER_ATTACHMENTS,
            count: remainingSlots,
          })
        : null;
    const added: ComposerAttachment[] = [];
    for (const file of files.slice(0, remainingSlots)) {
      const res = await readFileAsComposerAttachment(file);
      if (res.attachment) {
        added.push(res.attachment);
      } else if (res.error && !firstError) {
        firstError = res.error;
      }
    }
    if (added.length > 0) {
      setComposerAttachments((prev) =>
        mergeUniqueComposerAttachments(prev, added, MAX_COMPOSER_ATTACHMENTS)
      );
    }
    if (firstError) {
      setAttachmentError(firstError);
    }
  }, [t]);

  const handleRemoveComposerAttachment = useCallback((id: string) => {
    setComposerAttachments((prev) => prev.filter((item) => item.id !== id));
    setAttachmentError(null);
  }, []);

  const [busySendMode, setBusySendModeState] = useState<BusySendMode>(
    () => getBusySendPrefs().busySendMode
  );
  useEffect(() => {
    return subscribeBusySendPrefs((prefs) => {
      setBusySendModeState(prefs.busySendMode);
    });
  }, []);
  const [queuedMessages, setQueuedMessages] = useState<
    Array<
      QueuedComposerMessage & {
        attachments?: ComposerAttachment[];
        workbenchHandoff?: WorkbenchHandoffSnapshot;
      }
    >
  >([]);
  const [isSteering, setIsSteering] = useState(false);
  const [activeWorkspaceV2, setActiveWorkspaceV2] = useState<WorkspaceDetailView | null>(null);
  const workspaceSyncReqSeqRef = useRef(0);
  const workspaceRootByIdRef = useRef<Map<string, string | null>>(new Map());
  useEffect(() => {
    let alive = true;
    const syncActiveWorkspace = async () => {
      const reqSeq = ++workspaceSyncReqSeqRef.current;
      try {
        const list = await workspaceV2List(false);
        if (!alive || reqSeq !== workspaceSyncReqSeqRef.current) return;
        const nextRoots = new Map<string, string | null>();
        for (const item of list) {
          nextRoots.set(
            item.workspace.workspace_id,
            resolveWorkspaceRootDir(item.workspace.root_dir, item.workspace.scratch_root)
          );
        }
        workspaceRootByIdRef.current = nextRoots;
        const active = list.find((item) => item.active) ?? list[0] ?? null;
        if (!active) {
          setActiveWorkspaceV2(null);
          return;
        }
        const detail = await workspaceV2GetDetail(active.workspace.workspace_id);
        if (!alive || reqSeq !== workspaceSyncReqSeqRef.current) return;
        setActiveWorkspaceV2(detail);
      } catch {
        // Keep prior active workspace snapshot on transient bridge errors.
      }
    };
    void syncActiveWorkspace();
    const onSync = () => {
      void syncActiveWorkspace();
    };
    const unsubHost = subscribeDesktopHostEvent("agent:workspace-sync", onSync);
    window.addEventListener("agent:workspace-sync", onSync);
    return () => {
      alive = false;
      unsubHost();
      window.removeEventListener("agent:workspace-sync", onSync);
    };
  }, []);
  const [lineageDrawerState, setLineageDrawerState] = useState<{
    open: boolean;
    workspaceId: string | null;
    runId: string | null;
  }>({ open: false, workspaceId: null, runId: null });
  const activeWorkspaceV2Id = activeWorkspaceV2?.workspace.workspace_id ?? null;
  const activeWorkspaceV2IdRef = useRef<string | null>(activeWorkspaceV2Id);
  activeWorkspaceV2IdRef.current = activeWorkspaceV2Id;
  const acpHistoryReqSeqRef = useRef<number>(0);

  const refreshAcpHistory = useCallback(async () => {
    if (isFixtureMode || !isRealDesktop) return;
    const reqSeq = ++acpHistoryReqSeqRef.current;
    const reqWorkspaceId = activeWorkspaceV2Id;
    setAcpHistoryLoading(true);
    try {
      const list = await acpHistoryList({
        ...(reqWorkspaceId ? { workspaceId: reqWorkspaceId } : {}),
        limit: 50,
      });
      if (
        acpHistoryReqSeqRef.current !== reqSeq ||
        activeWorkspaceV2IdRef.current !== reqWorkspaceId
      ) {
        return;
      }
      setAcpHistoryItems(Array.isArray(list) ? list : []);
    } catch {
      /* Keep existing list on transient refresh failure */
    } finally {
      if (acpHistoryReqSeqRef.current === reqSeq) {
        setAcpHistoryLoading(false);
      }
    }
  }, [activeWorkspaceV2Id, isFixtureMode, isRealDesktop]);

  useEffect(() => {
    if (isFixtureMode || !isRealDesktop) return;
    void refreshAcpHistory();
  }, [isFixtureMode, isRealDesktop, refreshAcpHistory]);
  const activeWorkspaceRootDir = resolveWorkspaceRootDir(
    activeWorkspaceV2?.workspace.root_dir,
    activeWorkspaceV2?.workspace.scratch_root
  );
  const codeRunnerScriptsRef = useRef<ExecutableScriptArtifact[]>([]);
  codeRunnerScriptsRef.current = sessionScripts;
  const inlineCodeRunnerScriptRef = useRef<InlineCodeRunnerScriptOverride | null>(null);
  inlineCodeRunnerScriptRef.current = inlineCodeRunnerScript;
  const codeRunnerScriptRegistryRef = useRef<
    Map<string, { artifact: ExecutableScriptArtifact; workspaceRootDir: string | null }>
  >(new Map());
  const upsertedCodeRunnerKeysRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    const wsKey = activeWorkspaceV2Id ?? "__inline__";
    for (const s of sessionScripts) {
      codeRunnerScriptRegistryRef.current.set(`${wsKey}::${s.script_id}`, {
        artifact: s,
        workspaceRootDir: activeWorkspaceRootDir,
      });
    }
    if (inlineCodeRunnerScript) {
      codeRunnerScriptRegistryRef.current.set(
        `${wsKey}::${inlineCodeRunnerScript.artifact.script_id}`,
        {
          artifact: inlineCodeRunnerScript.artifact,
          workspaceRootDir: activeWorkspaceRootDir,
        }
      );
    }
    if (activeWorkspaceV2Id) {
      workspaceRootByIdRef.current.set(activeWorkspaceV2Id, activeWorkspaceRootDir);
    }
  }, [activeWorkspaceV2Id, activeWorkspaceRootDir, sessionScripts, inlineCodeRunnerScript]);

  useEffect(() => {
    setInlineCodeRunnerScript(null);
    setFilesPanelSelectedScriptId(null);
  }, [activeSessionId, activeWorkspaceV2Id]);

  useEffect(() => {
    if (!activeWorkspaceV2Id) {
      setSessionScripts([]);
      return;
    }
    let cancelled = false;
    void codeRunnerListScripts(activeWorkspaceV2Id, toBackendSessionIdForAcp(activeSessionId))
      .then((list) => {
        if (!cancelled && Array.isArray(list)) setSessionScripts(list);
      })
      .catch(() => {
        // Non-fatal outside Tauri runtime or when workspace has no scripts yet
      });
    return () => {
      cancelled = true;
    };
  }, [activeWorkspaceV2Id, activeSessionId, panelTab]);

  const handleCodeRunnerArtifactUpdated = useCallback(
    (
      artifact: ExecutableScriptArtifact,
      event: CodeRunnerArtifactUpdatedEvent,
      sourceWorkspaceId?: string,
      sourceWorkspaceRootDir?: string | null
    ) => {
      const wsKey = sourceWorkspaceId ?? activeWorkspaceV2Id ?? "__inline__";
      const dedupeKey = `${wsKey}::${event.script_id}::${event.run_id}::${event.lineage_entry_id ?? ""}`;
      if (upsertedCodeRunnerKeysRef.current.has(dedupeKey)) return;
      upsertedCodeRunnerKeysRef.current.add(dedupeKey);
      const targetMapWorkspaceId: MapWorkspaceId =
        toAgentMapWorkspaceIdForSession(artifact.session_id, activeSessionId) ??
        agentMapWorkspaceId;
      const resolvedWorkspaceRootDir = resolveWorkspaceRootForCodeRunnerEvent({
        eventWorkspaceId: wsKey,
        activeWorkspaceId: activeWorkspaceV2Id,
        activeWorkspaceRootDir,
        workspaceRootById: workspaceRootByIdRef.current,
        registeredWorkspaceRootDir: sourceWorkspaceRootDir,
      });
      void upsertCodeRunnerArtifactsToMapLayerRegistry(targetMapWorkspaceId, artifact, event, {
        autoZoom: false,
        workspaceRootDir: resolvedWorkspaceRootDir,
      })
        .then((res) => {
          setScriptRegisteredLayers(wsKey, artifact.script_id, res.count, res.bounds);
        })
        .catch(() => {
          setScriptRegisteredLayers(wsKey, artifact.script_id, 0, null);
        });
      setLineageRefreshNonce((n) => n + 1);
    },
    [activeSessionId, activeWorkspaceV2Id, activeWorkspaceRootDir, agentMapWorkspaceId]
  );

  useEffect(() => {
    return subscribeGlobalCodeRunnerArtifactUpdated((event, wsId) => {
      const registered = codeRunnerScriptRegistryRef.current.get(`${wsId}::${event.script_id}`);
      if (registered) {
        handleCodeRunnerArtifactUpdated(
          registered.artifact,
          event,
          wsId,
          registered.workspaceRootDir
        );
        return;
      }
      const activeWsKey = activeWorkspaceV2Id ?? "__inline__";
      if (wsId !== activeWsKey) return;
      const matched =
        codeRunnerScriptsRef.current.find((s) => s.script_id === event.script_id) ??
        (inlineCodeRunnerScriptRef.current?.artifact.script_id === event.script_id
          ? inlineCodeRunnerScriptRef.current.artifact
          : null);
      if (!matched) return;
      handleCodeRunnerArtifactUpdated(matched, event, wsId, activeWorkspaceRootDir);
    });
  }, [activeWorkspaceV2Id, activeWorkspaceRootDir, handleCodeRunnerArtifactUpdated]);

  useEffect(() => {
    return subscribeCodeRunnerArtifactUpdated((event) => {
      const eventWsId = event.workspace_id || activeWorkspaceV2Id || "__inline__";
      const existingRegistered = codeRunnerScriptRegistryRef.current.get(
        `${eventWsId}::${event.script_id}`
      );
      const eventWorkspaceRootDir = resolveWorkspaceRootForCodeRunnerEvent({
        eventWorkspaceId: eventWsId,
        activeWorkspaceId: activeWorkspaceV2Id,
        activeWorkspaceRootDir,
        workspaceRootById: workspaceRootByIdRef.current,
        registeredWorkspaceRootDir: existingRegistered?.workspaceRootDir ?? null,
      });
      const embeddedArtifact = event.artifact ?? null;
      if (embeddedArtifact) {
        if (!activeWorkspaceV2Id || eventWsId === activeWorkspaceV2Id) {
          setSessionScripts((prev) => [
            embeddedArtifact,
            ...prev.filter((s) => s.script_id !== embeddedArtifact.script_id),
          ]);
        }
        codeRunnerScriptRegistryRef.current.set(`${eventWsId}::${embeddedArtifact.script_id}`, {
          artifact: embeddedArtifact,
          workspaceRootDir: eventWorkspaceRootDir,
        });
        handleCodeRunnerArtifactUpdated(embeddedArtifact, event, eventWsId, eventWorkspaceRootDir);
        return;
      }
      const registered = codeRunnerScriptRegistryRef.current.get(`${eventWsId}::${event.script_id}`);
      if (registered) {
        handleCodeRunnerArtifactUpdated(
          registered.artifact,
          event,
          eventWsId,
          registered.workspaceRootDir
        );
        return;
      }
      if (!activeWorkspaceV2Id || eventWsId !== activeWorkspaceV2Id) return;
      const reqWsId = activeWorkspaceV2Id;
      const reqSessionId = activeSessionId;
      const reqWorkspaceRootDir = activeWorkspaceRootDir;
      void codeRunnerListScripts(reqWsId, toBackendSessionIdForAcp(reqSessionId))
        .then((list) => {
          if (!Array.isArray(list)) return;
          if (
            activeWorkspaceV2IdRef.current !== reqWsId ||
            activeSessionIdRef.current !== reqSessionId
          ) {
            return;
          }
          setSessionScripts(list);
          const matched = list.find((s) => s.script_id === event.script_id);
          if (matched) {
            handleCodeRunnerArtifactUpdated(matched, event, eventWsId, reqWorkspaceRootDir);
          }
        })
        .catch(() => {});
    });
  }, [activeSessionId, activeWorkspaceV2Id, activeWorkspaceRootDir, handleCodeRunnerArtifactUpdated]);

  const handleOpenGeoComputeInCodeRunner = useCallback(
    (output: GeoComputeOutput) => {
      const targetWsId = output.workspace_id || activeWorkspaceV2Id;
      const normTargetPath = output.script.rel_path.replace(/\\/g, "/").replace(/^\.\//, "");
      const findMatch = (list: readonly ExecutableScriptArtifact[]) =>
        (output.script_id ? list.find((s) => s.script_id === output.script_id) : undefined) ??
        list.find(
          (s) => s.script_rel_path.replace(/\\/g, "/").replace(/^\.\//, "") === normTargetPath
        ) ??
        null;

      const existing = findMatch(codeRunnerScriptsRef.current);
      setInlineCodeRunnerScript(null);
      if (existing) {
        setFilesPanelSelectedScriptId(existing.script_id);
        setFilesPanelSelectedPath(existing.script_rel_path);
      } else {
        setFilesPanelSelectedScriptId(output.script_id ?? null);
        setFilesPanelSelectedPath(normTargetPath);
      }
      setPanelTab("files");
      setDragPanelCollapsed(false);
      setPanelIntent("file-preview");
      setPanelRequested(true);
      onPanelOpenChange?.(true);

      if (targetWsId) {
        const reqWsId = activeWorkspaceV2Id;
        const reqSessionId = activeSessionId;
        void codeRunnerListScripts(targetWsId, null)
          .then((list) => {
            if (
              activeWorkspaceV2IdRef.current !== reqWsId ||
              activeSessionIdRef.current !== reqSessionId
            ) {
              return;
            }
            if (!Array.isArray(list)) return;
            const matched = findMatch(list);
            if (matched) {
              setSessionScripts((prev) => [
                matched,
                ...prev.filter((s) => s.script_id !== matched.script_id),
              ]);
              setFilesPanelSelectedScriptId(matched.script_id);
              setFilesPanelSelectedPath(matched.script_rel_path);
            }
          })
          .catch(() => {});
      }
    },
    [activeSessionId, activeWorkspaceV2Id, onPanelOpenChange]
  );

  const handleOpenGeeInCodeRunner = useCallback(
    (payload: GeeOpenInCodeRunnerPayload) => {
      const rawScriptId =
        payload.scriptId ||
        (payload.approvalId ? `gee_${payload.approvalId}` : `gee_script_${Date.now()}`);
      const sanitizedId = rawScriptId
        .trim()
        .replace(/[^a-zA-Z0-9_-]+/g, "_")
        .replace(/^[^a-zA-Z0-9]+/, "");
      const scriptId = (sanitizedId ? sanitizedId : `gee_${Date.now()}`).slice(0, 64);
      const existing = codeRunnerScriptsRef.current.find((s) => s.script_id === scriptId) ?? null;
      const ext = payload.language === "javascript" ? "js" : "py";
      const relPath = `scripts/gee/${scriptId}.${ext}`;
      const backendSessionId = toBackendSessionIdForAcp(activeSessionId);
      const registeredTarget = {
        kind: "cloud_gee" as const,
        language: payload.language,
        project_id: payload.projectId ?? null,
        bbox: resolveCloudGeeRegistrationBbox(payload.bbox),
        scale_m: payload.scaleM ?? null,
      };
      const fallbackTarget = {
        ...registeredTarget,
        bbox: payload.bbox ?? ([-180, -85, 180, 85] as [number, number, number, number]),
      };
      const fallbackArtifact: ExecutableScriptArtifact = {
        schema_version: 1,
        script_id: scriptId,
        title: payload.title,
        session_id: backendSessionId ?? activeSessionId,
        target: fallbackTarget,
        script_rel_path: relPath,
        current_version: 1,
        parameters: [],
        zone_r_inputs: [],
        zone_w_output: {
          workspace_id: activeWorkspaceV2Id ?? "__inline__",
          output_rel_dir: `outputs/code_runs/${scriptId}`,
          expected_layers: [],
        },
        timeout_sec: 120,
        created_at_utc: new Date().toISOString(),
        updated_at_utc: new Date().toISOString(),
      };

      if (existing) {
        setInlineCodeRunnerScript(null);
        setFilesPanelSelectedScriptId(existing.script_id);
        setFilesPanelSelectedPath(existing.script_rel_path);
      } else if (activeWorkspaceV2Id) {
        const reqWsId = activeWorkspaceV2Id;
        const reqSessionId = activeSessionId;
        setInlineCodeRunnerScript(null);
        setFilesPanelSelectedScriptId(scriptId);
        setFilesPanelSelectedPath(relPath);
        void codeRunnerRegisterScript({
          workspace_id: activeWorkspaceV2Id,
          script_id: scriptId,
          title: payload.title,
          session_id: backendSessionId,
          target: registeredTarget,
          script_rel_path: relPath,
          code: payload.code,
          parameters: [],
          timeout_sec: 120,
        })
          .then((res) => {
            if (
              activeWorkspaceV2IdRef.current !== reqWsId ||
              activeSessionIdRef.current !== reqSessionId
            ) {
              return;
            }
            setInlineCodeRunnerScript(null);
            setSessionScripts((prev) => [
              res.artifact,
              ...prev.filter((s) => s.script_id !== res.artifact.script_id),
            ]);
            setFilesPanelSelectedScriptId(res.artifact.script_id);
            setFilesPanelSelectedPath(res.artifact.script_rel_path);
          })
          .catch(() => {
            if (
              activeWorkspaceV2IdRef.current !== reqWsId ||
              activeSessionIdRef.current !== reqSessionId
            ) {
              return;
            }
            // Graceful fallback to inline_gee outside Tauri runtime or in browser mock tests
            setInlineCodeRunnerScript({ artifact: fallbackArtifact, code: payload.code, revisions: [] });
            setFilesPanelSelectedScriptId(scriptId);
            setFilesPanelSelectedPath(relPath);
          });
      } else {
        setInlineCodeRunnerScript({ artifact: fallbackArtifact, code: payload.code, revisions: [] });
        setFilesPanelSelectedScriptId(scriptId);
        setFilesPanelSelectedPath(relPath);
      }
      setPanelTab("files");
      setDragPanelCollapsed(false);
      setPanelIntent("file-preview");
      setPanelRequested(true);
      onPanelOpenChange?.(true);
    },
    [activeSessionId, activeWorkspaceV2Id, onPanelOpenChange]
  );
  useEffect(() => {
    setLineageDrawerState((prev) => {
      if (!prev.open && prev.workspaceId === null && prev.runId === null) {
        return prev;
      }
      if (activeWorkspaceV2Id === null || prev.workspaceId !== activeWorkspaceV2Id) {
        return { open: false, workspaceId: null, runId: null };
      }
      return prev;
    });
  }, [activeWorkspaceV2Id]);
  const [steerQueueItems, setSteerQueueItems] = useState<SteerItem[]>([]);
  const steerQueueItemsRef = useRef<SteerItem[]>([]);
  steerQueueItemsRef.current = steerQueueItems;
  const steerReqSeqRef = useRef(0);
  const appliedSteerIds = useMemo(() => extractAppliedSteerIds(events), [events]);
  const visibleSteerQueue = useMemo(
    () =>
      steerQueueItems.filter(
        (item) =>
          !appliedSteerIds.has(item.steer_id) &&
          (!item.optimistic_id || !appliedSteerIds.has(item.optimistic_id))
      ),
    [steerQueueItems, appliedSteerIds]
  );
  const latestCompactionStatus = useMemo(
    () => extractLatestCompactionStatus(events),
    [events]
  );
  useEffect(() => {
    const reqId = ++steerReqSeqRef.current;
    setSteerQueueItems([]);
    if (!activeSessionId || !activeRunId || isSyntheticAcpUiSessionId(activeSessionId)) return;
    void agentRunSteerList(activeSessionId, activeRunId)
      .then((items) => {
        if (reqId !== steerReqSeqRef.current) return;
        if (activeSessionIdRef.current !== activeSessionId) return;
        setSteerQueueItems(items);
      })
      .catch(() => {
        // ignore if run already finished
      });
  }, [activeSessionId, activeRunId]);
  const handleEnqueueSteer = useCallback(
    async (channel: SteerChannel, text: string) => {
      const sid = activeSessionIdRef.current;
      const rid = activeRunId;
      if (!sid || !rid) return;
      const reqId = steerReqSeqRef.current;
      const optimisticId = `opt-${Date.now()}`;
      try {
        const item = await agentRunSteer(sid, rid, channel, text, optimisticId);
        if (reqId !== steerReqSeqRef.current || activeSessionIdRef.current !== sid) return;
        setSteerQueueItems((prev) =>
          prev.some((existing) => existing.steer_id === item.steer_id) ? prev : [...prev, item]
        );
      } catch (err) {
        setActionError(
          t("agent.steerQueue.enqueueError", {
            error: String(err),
          })
        );
      }
    },
    [activeRunId, t]
  );
  const handleWithdrawSteer = useCallback(
    async (steerId: string) => {
      const sid = activeSessionIdRef.current;
      const rid = activeRunId;
      if (!sid || !rid) return;
      const reqId = steerReqSeqRef.current;
      try {
        await agentRunSteerWithdraw(sid, rid, steerId);
        if (reqId !== steerReqSeqRef.current || activeSessionIdRef.current !== sid) return;
        setSteerQueueItems((prev) => prev.filter((item) => item.steer_id !== steerId));
      } catch {
        // ignore if already consumed
      }
    },
    [activeRunId]
  );
  const handleClearSteerQueue = useCallback(async () => {
    const sid = activeSessionIdRef.current;
    const rid = activeRunId;
    if (!sid || !rid) return;
    const reqId = steerReqSeqRef.current;
    try {
      await agentRunSteerClear(sid, rid);
      if (reqId !== steerReqSeqRef.current || activeSessionIdRef.current !== sid) return;
      setSteerQueueItems([]);
    } catch {
      // ignore if already cleared
    }
  }, [activeRunId]);
  const regenInFlightRef = useRef(false);
  const [regenInFlight, setRegenInFlight] = useState(false);
  const pendingSteerPayloadRef = useRef<{
    text: string;
    attachments?: ComposerAttachment[];
    workbenchHandoff?: WorkbenchHandoffSnapshot;
  } | null>(null);
  useEffect(() => {
    setQueuedMessages([]);
    setIsSteering(false);
    pendingSteerPayloadRef.current = null;
    setAttachmentError(null);
    const nextDraftKey = activeSessionId || "__new__";
    const rememberedDraft = Object.prototype.hasOwnProperty.call(
      sessionDraftsRef.current,
      nextDraftKey
    )
      ? sessionDraftsRef.current[nextDraftKey]
      : loadStoredSessionDraft(nextDraftKey);
    sessionDraftsRef.current[nextDraftKey] = rememberedDraft;
    setInputTextState(rememberedDraft);
    const sessionKey = activeSessionId || "__global__";
    modelSelectionRef.current = readSessionModelSelection(activeSessionId);
    const savedTrack = readSessionExecutionTrack(activeSessionId);
    if (savedTrack?.execution_track === "acp_local" && savedTrack.acp_adapter_id) {
      const savedKey = acpAdapterKey(savedTrack.acp_adapter_id, savedTrack.acp_custom_id);
      setSessionTrackMeta("acp_local");
      setSessionTrackAdapterKey(savedKey);
      const matched = acpAdapters.find(
        (a) => acpAdapterKey(a.adapterId, a.customId) === savedKey
      );
      if (matched) {
        setSelectedAcpAdapter(matched);
      }
    } else {
      setSessionTrackMeta("native_harness");
      setSessionTrackAdapterKey(null);
      setSelectedAcpAdapter(null);
    }
    // The ref now holds the CURRENT session's initialized selection; recompute
    // composer health immediately so a stale previous session cannot leak a
    // send lock into a healthy default/no-entry conversation (and vice versa).
    setModelSelectionVersion((v) => v + 1);
  }, [activeSessionId, acpAdapters]);

  // 10. 滚动跟随与跳至最新 (基线 4b-2)
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const [shouldAutoScroll, setShouldAutoScroll] = useState<boolean>(true);
  const pinDisengagedRef = useRef<boolean>(false);
  const userScrollIntentRef = useRef<boolean>(false);
  const programmaticScrollUntilRef = useRef<number>(0);
  const [showScrollBottomBtn, setShowScrollBottomBtn] = useState<boolean>(false);

  // 11. 临时状态提示与错误
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionErrorNeedsSignIn, setActionErrorNeedsSignIn] = useState(false);
  const [demoNotice, setDemoNotice] = useState<string | null>(null);

  // 刷新渠道就绪状态
  const checkChannels = useCallback(async () => {
    if (forcedSubscene === "no-channel") {
      setChannels([]);
      setChannelReadiness({
        ready: false,
        disabled: true,
        reason_zh: t("agent.channels.unconfigured"),
      });
      return;
    }
    if (!bridge?.agent) {
      if (isFixtureMode && fixtureChannelsFactory) {
        const fixtureChannels = fixtureChannelsFactory();
        setChannels(fixtureChannels);
        setChannelReadiness(channelReadinessFromViews(fixtureChannels));
      } else {
        setChannels([]);
        setChannelReadiness({
          ready: false,
          disabled: true,
          reason_zh: t("agent.channels.unavailable"),
        });
      }
      return;
    }
    try {
      // 底层对应 agent_channels_get
      const views = await bridge.agent.channelsGet();
      setChannels(views);
      setChannelReadiness(channelReadinessFromViews(views));
    } catch {
      setChannels([]);
      setChannelReadiness({
        ready: false,
        disabled: true,
        reason_zh: t("agent.channels.loadFailed"),
      });
    }
  }, [bridge?.agent, forcedSubscene, isFixtureMode]);

  useEffect(() => {
    checkChannels();
  }, [checkChannels]);

  useEffect(() => {
    return subscribeChannelsChanged(() => {
      void checkChannels();
    });
  }, [checkChannels]);

  useEffect(() => {
    return subscribeDesktopHostEvent("agent:channels-updated", () => {
      notifyChannelsChanged();
    });
  }, []);

  // 刷新会话列表
  const refreshSessions = useCallback(
    async (selectId?: string) => {
      const targetSelectId = selectId || openSessionId || null;
      if (isFixtureMode && fixtureSessionsFactory) {
        const fixtureSessions = fixtureSessionsFactory();
        setSessions(fixtureSessions);
        if (targetSelectId) {
          setActiveSessionId(targetSelectId);
        } else if (forcedSubscene) {
          setActiveSessionId(fixtureSessions[0]?.session_id || "");
        } else {
          setActiveSessionId((prev) => (openSessionId || prev ? (openSessionId || prev) : ""));
        }
        setLoadingSessions(false);
        return;
      }
      if (!bridge?.agent) {
        setSessions([]);
        setActiveSessionId((prev) => (openSessionId || prev ? (openSessionId || prev) : ""));
        setLoadingSessions(false);
        return;
      }
      const token = sessionGuard.capture();
      try {
        setLoadingSessions(true);
        // 底层对应 agent_sessions_list
        const list = await bridge.agent.sessionsList();
        const liveIds = new Set(list.map((s) => s.session_id));
        setSessions((prev) => {
          for (const existing of prev) {
            if (!liveIds.has(existing.session_id)) {
              threadLedger.evictSession(existing.session_id);
              clearRetainedPartialsForSession(existing.session_id);
            }
          }
          return list;
        });
        // 请求期间点过「新对话」：不再选中旧会话
        if (targetSelectId && sessionGuard.noNewChatSince(token)) {
          setActiveSessionId(targetSelectId);
        }
      } catch {
        setActionError(t("agent.workbench.sessionsLoadFailed"));
      } finally {
        setLoadingSessions(false);
      }
    },
    [bridge?.agent, forcedSubscene, isFixtureMode, openSessionId, sessionGuard]
  );

  useEffect(() => {
    refreshSessions(openSessionId || undefined);
  }, [refreshSessions, openSessionId]);

  // 侧栏/历史页重命名、移动等整理操作后同步会话标题
  useEffect(() => subscribeSessionsChanged(() => void refreshSessions()), [refreshSessions]);

  // 渠道切换处理
  const handleChannelSelect = useCallback(
    async (id: string) => {
      if (onAgentChannelSelect) {
        onAgentChannelSelect(id);
      }
      if (isRealDesktop && bridge?.agent) {
        try {
          const updatedViews = await bridge.agent.channelsSetDefault(id);
          setChannels(updatedViews);
          setChannelReadiness(channelReadinessFromViews(updatedViews));
        } catch (err: any) {
          setActionError(explainActionError(err, t("agent.channels.switchFailed")));
        }
      } else if (isFixtureMode) {
        setChannels((prev) =>
          prev.map((c) => ({
            ...c,
            is_default: c.id === id,
          }))
        );
        setDemoNotice(t("agent.workbench.demoChannelChanged"));
      }
    },
    [bridge?.agent, isFixtureMode, isRealDesktop, onAgentChannelSelect]
  );

  // 矢量文件导入处理
  const handleVectorFile = useCallback(
    async (files: readonly File[]) => {
      const sessionId = activeSessionIdRef.current || null;
      const generation = ++vectorImportGenerationRef.current;
      const isCurrent = () => isCurrentVectorImport(sessionId, generation);
      setPendingVectorPreview(null);
      setVectorBusy(true);
      setVectorError(null);
      try {
        const parsed = await previewVectorFromHtml5Files(files);
        if (!isCurrent()) return;
        if (!parsed.ok) {
          setVectorError(parsed.error);
          return;
        }
        const preview = parsed.preview;
        if (!preview.geojson) {
          setVectorError(t("agent.workbench.noGeometry"));
          return;
        }
        if (preview.features && preview.features.length > 1) {
          setPendingVectorPreview({ fileName: parsed.primaryFile, preview, sessionId, generation });
          return;
        }
        const featureIds = preview.features
          ? preview.features.map(
              (f) => f.id || (f.properties?.id as string) || String(f.index ?? 0)
            )
          : [];
        const displayName = vectorAoiDisplayName(parsed.primaryFile) || t("agent.workbench.vectorSelection");
        const result = await importVectorPreview(preview, parsed.primaryFile, {
          persistWorkingAoi: false,
          featureIds,
          displayName,
        });
        if (!isCurrent()) return;
        if (!result.ok) {
          setVectorError(result.error || t("agent.workbench.vectorNormalizeFailed"));
          return;
        }
        onUpdateWorkbenchAoi?.(result.bbox, displayName, result.geometry, sessionId);
      } catch (err) {
        if (isCurrent()) setVectorError(vectorImportErrorMessage(err, t("agent.workbench.vectorUnknownError")));
      } finally {
        if (isCurrent()) setVectorBusy(false);
      }
    },
    [isCurrentVectorImport, onUpdateWorkbenchAoi]
  );

  const handleVectorPaths = useCallback(async (paths: readonly string[]) => {
    const sessionId = activeSessionIdRef.current || null;
    const generation = ++vectorImportGenerationRef.current;
    const isCurrent = () => isCurrentVectorImport(sessionId, generation);
    setPendingVectorPreview(null);
    setVectorBusy(true);
    setVectorError(null);
    try {
      const parsed = await previewVectorFromNativePaths(paths);
      if (!isCurrent()) return;
      if (!parsed.ok) {
        setVectorError(parsed.error);
        return;
      }
      if ((parsed.preview.features?.length ?? 0) > 1) {
        setPendingVectorPreview({ fileName: parsed.primaryFile, preview: parsed.preview, sessionId, generation });
        return;
      }
      // Agent path imports update only this conversation's AOI; they must not
      // replace the Manual Workbench's persisted working AOI.
      const imported = await importVectorPreview(parsed.preview, parsed.primaryFile, { persistWorkingAoi: false });
      if (!isCurrent()) return;
      if (!imported.ok) {
        setVectorError(imported.error);
        return;
      }
      onUpdateWorkbenchAoi?.(imported.bbox, imported.label, imported.geometry, sessionId);
    } catch (err) {
      if (isCurrent()) setVectorError(vectorImportErrorMessage(err, t("agent.workbench.vectorUnknownError")));
    } finally {
      if (isCurrent()) setVectorBusy(false);
    }
  }, [isCurrentVectorImport, onUpdateWorkbenchAoi]);

  const agentDropContainerRef = useRef<HTMLDivElement | null>(null);
  const [agentNativeDragOver, setAgentNativeDragOver] = useState(false);

  const loadGisToMapGenRef = useRef(0);
  const agentDropContextGenRef = useRef(0);
  const activeGisDropContextRef = useRef(`${activeSessionId ?? ""}:${newChatNonce ?? 0}`);
  activeGisDropContextRef.current = `${activeSessionId ?? ""}:${newChatNonce ?? 0}`;

  useEffect(() => {
    loadGisToMapGenRef.current += 1;
    agentDropContextGenRef.current += 1;
    return () => {
      loadGisToMapGenRef.current += 1;
      agentDropContextGenRef.current += 1;
    };
  }, [activeSessionId, newChatNonce]);

  const handleLoadGisAttachmentToMap = useCallback(
    async (att: ComposerAttachment) => {
      if (!att.localPath) return;
      const myGen = (loadGisToMapGenRef.current += 1);
      const myContextKey = activeGisDropContextRef.current;
      const isCurrent = () =>
        loadGisToMapGenRef.current === myGen &&
        activeGisDropContextRef.current === myContextKey;
      setAttachmentError(null);
      try {
        const inspected = await inspectLocalGisFile(att.localPath, { renderPreview: true });
        if (!isCurrent()) return;
        const pushed = pushLocalGisResultToMapLayer(inspected, agentMapWorkspaceId);
        if (!pushed.ok) {
          setAttachmentError(pushed.error);
          return;
        }
        openSplitPanel("map");
        if (pushed.layer.bbox) {
          const [west, south, east, north] = pushed.layer.bbox;
          triggerFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
        }
      } catch (err) {
        if (!isCurrent()) return;
        setAttachmentError(
          vectorImportErrorMessage(err, t("errors.bridgeText.localGisReadFailed"))
        );
      }
    },
    [agentMapWorkspaceId, openSplitPanel, triggerFocusBounds, t]
  );

  const handleAgentNativeDroppedPaths = useCallback(
    async (paths: readonly string[]) => {
      const myContextGen = agentDropContextGenRef.current;
      const myContextKey = activeGisDropContextRef.current;
      const isCurrentContext = () =>
        agentDropContextGenRef.current === myContextGen &&
        activeGisDropContextRef.current === myContextKey;
      const gisPaths = normalizeDroppedGisPaths(paths);
      const hasInspectBridge =
        typeof getDesktopShellBridge().application.inspectLocalGisFile === "function";
      if (gisPaths.length > 0 && hasInspectBridge) {
        setAttachmentError(null);
        const currentCount = composerAttachmentsRef.current.length;
        const remainingSlots = Math.max(0, MAX_COMPOSER_ATTACHMENTS - currentCount);
        if (remainingSlots <= 0) {
          setAttachmentError(
            t("agent.composer.maxAttachmentsError", { max: MAX_COMPOSER_ATTACHMENTS })
          );
          return;
        }
        let firstError: string | null =
          gisPaths.length > remainingSlots
            ? t("agent.composer.maxAttachmentsTruncatedError", {
                max: MAX_COMPOSER_ATTACHMENTS,
                count: remainingSlots,
              })
            : null;
        const added: ComposerAttachment[] = [];
        for (const targetPath of gisPaths.slice(0, remainingSlots)) {
          const inspected = await inspectLocalGisFile(targetPath, { renderPreview: false });
          if (!isCurrentContext()) return;
          if (inspected.ok) {
            added.push(createComposerGisRefAttachment(inspected));
          } else if (!firstError) {
            firstError = inspected.error;
          }
        }
        if (!isCurrentContext()) return;
        if (added.length > 0) {
          setComposerAttachments((prev) =>
            mergeUniqueComposerAttachments(prev, added, MAX_COMPOSER_ATTACHMENTS)
          );
        }
        if (firstError) {
          setAttachmentError(firstError);
        }
        return;
      }
      await handleVectorPaths(paths);
    },
    [handleVectorPaths, t]
  );

  useNativeVectorDropTarget({
    enabled: true,
    priority: 12,
    containerRef: agentDropContainerRef,
    onHoverChange: setAgentNativeDragOver,
    onPathsDropped: (paths) => { void handleAgentNativeDroppedPaths(paths); },
  });

  const handlePickVectorFiles = useCallback(async () => {
    if (!isTauriDesktopHost()) return;
    setVectorBusy(true);
    setVectorError(null);
    try {
      const picked = await pickOpenFiles(t("agent.composer.uploadVector"), [...VECTOR_FILE_DIALOG_FILTERS]);
      if (!picked.ok) {
        setVectorError(vectorImportErrorMessage(picked, t("agent.workbench.vectorUnknownError")));
        return;
      }
      if (picked.paths && picked.paths.length > 0) await handleVectorPaths(picked.paths);
    } catch (err) {
      setVectorError(vectorImportErrorMessage(err, t("agent.workbench.vectorUnknownError")));
    } finally {
      setVectorBusy(false);
    }
  }, [handleVectorPaths]);

  const handleConfirmVectorPicker = useCallback(
    async (params: {
      featureIds: string[];
      displayField: string;
      displayName: string;
    }) => {
      if (!pendingVectorPreview || !pendingVectorPreview.preview.geojson) return;
      const { sessionId, generation } = pendingVectorPreview;
      if (!isCurrentVectorImport(sessionId, generation)) {
        setPendingVectorPreview(null);
        return;
      }
      setVectorBusy(true);
      setVectorError(null);
      try {
        const result = await importVectorPreview(pendingVectorPreview.preview, pendingVectorPreview.fileName, {
          persistWorkingAoi: false,
          featureIds: params.featureIds,
          displayName: params.displayName,
        });
        if (!isCurrentVectorImport(sessionId, generation)) return;
        if (!result.ok) {
          setVectorError(result.error || t("agent.workbench.vectorNormalizeFailed"));
          return;
        }
        onUpdateWorkbenchAoi?.(result.bbox, params.displayName, result.geometry, sessionId);
        setPendingVectorPreview(null);
      } catch (err) {
        if (isCurrentVectorImport(sessionId, generation)) {
          setVectorError(vectorImportErrorMessage(err, t("agent.workbench.vectorUnknownError")));
        }
      } finally {
        if (isCurrentVectorImport(sessionId, generation)) setVectorBusy(false);
      }
    },
    [isCurrentVectorImport, pendingVectorPreview, onUpdateWorkbenchAoi]
  );

  // 权限模式状态
  const [permissionView, setPermissionView] = useState<AgentPermissionModeView | null>(null);
  const [permissionStatus, setPermissionStatus] = useState<"loading" | "ready" | "error">("loading");
  const [pendingSessionMode, setPendingSessionMode] = useState<AgentPermissionMode | null>(null);
  const permissionReqSeqRef = useRef(0);

  // 只要 pendingSessionMode 非 null，选择器就展示待用模式
  const displayedPermissionViewValue = useMemo(() => {
    return displayedPermissionView(permissionView, pendingSessionMode);
  }, [permissionView, pendingSessionMode]);

  // 拉取权限模式视图
  useEffect(() => {
    let cancelled = false;
    const loadPermission = async () => {
      if (isFixtureMode) {
        if (fixturePermissionViewFactory) {
          setPermissionView(fixturePermissionViewFactory());
        }
        setPermissionStatus("ready");
        return;
      }
      if (!bridge?.agent) {
        setPermissionStatus("error");
        return;
      }
      setPermissionStatus("loading");
      const reqSeq = ++permissionReqSeqRef.current;
      try {
        const effectivePermSessionId =
          activeSessionId && !isSyntheticAcpUiSessionId(activeSessionId)
            ? activeSessionId
            : null;
        const view = await bridge.agent.permissionModeGet(effectivePermSessionId);
        if (!cancelled && reqSeq === permissionReqSeqRef.current) {
          setPermissionView(view);
          setPermissionStatus("ready");
        }
      } catch {
        if (!cancelled && reqSeq === permissionReqSeqRef.current) {
          setPermissionStatus("error");
        }
      }
    };
    void loadPermission();
    return () => {
      cancelled = true;
    };
  }, [activeSessionId, isFixtureMode, bridge]);

  const handlePermissionSelect = useCallback(
    async (mode: AgentPermissionMode) => {
      if (isFixtureMode) {
        setPermissionView((prev) =>
          prev
            ? {
                ...prev,
                effective: mode,
                session_override: mode,
              }
            : null
        );
        return;
      }
      if (!activeSessionId || isSyntheticAcpUiSessionId(activeSessionId)) {
        setPendingSessionMode(mode);
        return;
      }
      if (!bridge?.agent) return;
      permissionReqSeqRef.current++;
      const updated = await bridge.agent.permissionModeSetSession(activeSessionId, mode);
      setPermissionView(updated);
    },
    [activeSessionId, isFixtureMode, bridge]
  );

  const handlePermissionClearSession = useCallback(async () => {
    if (isFixtureMode) {
      setPermissionView((prev) =>
        prev
          ? {
              ...prev,
              effective: prev.global_default,
              session_override: null,
            }
          : null
      );
      return;
    }
    if (!activeSessionId || isSyntheticAcpUiSessionId(activeSessionId)) {
      setPendingSessionMode(null);
      return;
    }
    if (!bridge?.agent) return;
    permissionReqSeqRef.current++;
    const updated = await bridge.agent.permissionModeSetSession(activeSessionId, null);
    setPermissionView(updated);
  }, [activeSessionId, isFixtureMode, bridge]);

  const handlePermissionSetGlobal = useCallback(
    async (mode: AgentPermissionMode) => {
      if (isFixtureMode) {
        setPermissionView((prev) =>
          prev
            ? {
                ...prev,
                global_default: mode,
                effective: prev.session_override ?? mode,
              }
            : null
        );
        return;
      }
      if (!bridge?.agent) return;
      permissionReqSeqRef.current++;
      await bridge.agent.permissionModeSetGlobal(mode);
      const reqSeq = ++permissionReqSeqRef.current;
      const effectivePermSessionId =
        activeSessionId && !isSyntheticAcpUiSessionId(activeSessionId)
          ? activeSessionId
          : null;
      const refreshed = await bridge.agent.permissionModeGet(effectivePermSessionId);
      if (reqSeq === permissionReqSeqRef.current) {
        setPermissionView(refreshed);
      }
    },
    [activeSessionId, isFixtureMode, bridge]
  );

  // 切换会话时重置并拉取历史事件和 Runs
  const loadSessionHistory = useCallback(async (sessionId: string) => {
    if (!sessionId) {
      setLoadingSessionHistory(false);
      setEvents([]);
      setRuns([]);
      cursorRef.current = 0;
      return;
    }
    if (isSyntheticAcpUiSessionId(sessionId)) {
      const readonlyHistoryId = extractAcpHistoryIdFromReadOnlyUiId(sessionId);
      if (
        readonlyHistoryId &&
        isRealDesktop &&
        !isFixtureMode &&
        (eventsSessionIdRef.current !== sessionId || eventsRef.current.length === 0)
      ) {
        const token = sessionGuard.capture();
        setLoadingSessionHistory(true);
        try {
          const record = await acpHistoryLoad(readonlyHistoryId);
          if (
            activeSessionIdRef.current !== sessionId ||
            !sessionGuard.stillCurrent(token)
          ) {
            return;
          }
          const hydrated = hydrateAcpHistoryRecordToEvents(record);
          const matchedAdapter = resolveResumeAdapterRef.current(record.metadata);
          eventsRef.current = hydrated.events;
          eventsSessionIdRef.current = sessionId;
          setEvents(hydrated.events);
          setRuns([]);
          activeAcpSeqRef.current = hydrated.nextSeq;
          setSessionTrackMeta("acp_local");
          setSessionTrackAdapterKey(
            matchedAdapter
              ? acpAdapterKey(matchedAdapter.adapterId, matchedAdapter.customId)
              : record.metadata.adapterId
          );
          if (matchedAdapter) {
            setSelectedAcpAdapter(matchedAdapter);
          }
          saveSessionExecutionTrack(sessionId, {
            execution_track: "acp_local",
            acp_adapter_id: record.metadata.adapterId,
            ...(matchedAdapter?.customId ? { acp_custom_id: matchedAdapter.customId } : {}),
            acp_display_name: record.metadata.adapterLabel,
          });
          const cachedNotice = getAcpReadOnlyNotice(sessionId);
          const nextNotice = cachedNotice ?? {
            reason: record.metadata.supportsLoadSession
              ? "adapter_unavailable"
              : "adapter_no_load_session",
            adapterId: record.metadata.adapterId,
            adapterLabel: record.metadata.adapterLabel,
          };
          rememberAcpReadOnlyNotice(sessionId, nextNotice);
          setAcpReadOnlyNotice(nextNotice);
        } catch {
          if (
            activeSessionIdRef.current !== sessionId ||
            !sessionGuard.stillCurrent(token)
          ) {
            return;
          }
          clearAcpReadOnlyNotice(sessionId);
          setAcpReadOnlyNotice(null);
          activeSessionIdRef.current = "";
          eventsRef.current = [];
          eventsSessionIdRef.current = "";
          setEvents([]);
          setRuns([]);
          setActiveSessionId("");
        } finally {
          if (
            activeSessionIdRef.current === sessionId ||
            activeSessionIdRef.current === ""
          ) {
            setLoadingSessionHistory(false);
          }
        }
        return;
      }
      setLoadingSessionHistory(false);
      return;
    }

    if (isFixtureMode && fixtureEventsFactory && fixtureRunsFactory) {
      setLoadingSessionHistory(false);
      const fixtureEvents = fixtureEventsFactory(forcedSubscene);
      for (const cid of newlySettledSearchCallIds(fixtureEvents, seenSearchCallIdsRef.current)) {
        seenSearchCallIdsRef.current.add(cid);
      }
      lastProcessedWorkspaceSeqRef.current = fixtureEvents.reduce(
        (acc, e) => (typeof e.seq === "number" && e.seq > acc ? e.seq : acc),
        0
      );
      loadedHistorySessionRef.current = sessionId;
      setEvents(fixtureEvents);
      cursorRef.current = fixtureEvents.length;
      setRuns(fixtureRunsFactory(sessionId));
      return;
    }

    if (!bridge?.agent) {
      setLoadingSessionHistory(false);
      setEvents([]);
      setRuns([]);
      cursorRef.current = 0;
      lastProcessedWorkspaceSeqRef.current = 0;
      loadedHistorySessionRef.current = "";
      return;
    }

    const token = sessionGuard.capture();
    if (lastFencedSessionIdRef.current !== sessionId) {
      lastFencedSessionIdRef.current = sessionId;
      threadLedger.recordSessionEntry(sessionId);
    }
    const requestStartedAt = threadLedger.nextMonotonicStamp();
    const isAuthoritativeReset = authoritativeResetSessionRef.current === sessionId;
    if (isAuthoritativeReset) {
      authoritativeResetSessionRef.current = null;
    }
    const prevForSession =
      eventsSessionIdRef.current === sessionId ? eventsRef.current : [];
    setLoadingSessionHistory(true);
    try {
      cursorRef.current = 0;
      // 底层对应 agent_stream_poll 从 0 开始回填完整历史
      const page = await bridge.agent.streamPoll(sessionId, 0);
      // 期间换了会话或点了「新对话」：丢弃
      if (token.sessionId !== sessionId || !sessionGuard.stillCurrent(token)) return;
      const pageMeta = (page as { ledger_meta?: SessionLedgerMeta | null }).ledger_meta ?? null;
      const currentEntryFenceMs = threadLedger.getSessionEntryFence(sessionId);
      const reconciledHistory = reconcileStreamEventsWithLedger(
        threadLedger,
        sessionId,
        prevForSession,
        page.events,
        {
          requestedAt: requestStartedAt,
          entryFenceMs: currentEntryFenceMs,
          mode: "full",
          ledgerMeta: pageMeta,
          isAuthoritativeReset,
        }
      );
      if (reconciledHistory.blocked) return;
      const historyPageEvents = reconciledHistory.events as AgentStreamEvent[];
      for (const cid of newlySettledSearchCallIds(historyPageEvents, seenSearchCallIdsRef.current)) {
        seenSearchCallIdsRef.current.add(cid);
      }
      // 仅对刚创建/正在运行的会话允许首包触发面板同步；历史已完成会话静默回填
      const runList = await bridge.agent.runsList(sessionId);
      if (!sessionGuard.stillCurrent(token)) return;
      const runningRun = runList.find((r) => r.status === "running");
      const runningRunId =
        typeof runningRun?.run_id === "string" ? runningRun.run_id.trim() : "";
      const maxLoadedSeq = historyPageEvents.reduce(
        (acc, e) => (typeof e.seq === "number" && e.seq > acc ? e.seq : acc),
        0
      );
      const eventRunId = (event: AgentStreamEvent): string => {
        const payload = (event.payload || {}) as Record<string, unknown>;
        return typeof payload.run_id === "string" ? payload.run_id.trim() : "";
      };
      // Switching into a running multi-turn session must still treat prior
      // completed turns as history, while events already emitted by the active
      // running run keep their previous live behaviour (plan_card /
      // progress_card(working_aoi_set) / workspace_sync(aoi_changed) auto-expand
      // the split map and sync AOI). Align the stream cursor to the loaded
      // history tail so only newer streaming events arrive from streamPoll.
      let firstRunningRunSeq: number | null = null;
      if (runningRunId) {
        for (const event of historyPageEvents) {
          if (typeof event.seq !== "number" || eventRunId(event) !== runningRunId) continue;
          firstRunningRunSeq =
            firstRunningRunSeq === null ? event.seq : Math.min(firstRunningRunSeq, event.seq);
        }
      }
      lastProcessedWorkspaceSeqRef.current =
        firstRunningRunSeq !== null ? Math.max(0, firstRunningRunSeq - 1) : maxLoadedSeq;
      cursorRef.current = maxLoadedSeq;
      loadedHistorySessionRef.current = sessionId;
      eventsSessionIdRef.current = sessionId;
      eventsRef.current = historyPageEvents;
      setEvents(historyPageEvents);
      setRuns(runList);

      // Replay persisted artifacts from prior turns silently into `agent:<sid>`
      // (idempotent, autoZoom off, no forced panel open / chat re-emission).
      // The active running run's events are excluded here and processed live so
      // their existing auto-focus behaviour stays intact without duplicating them.
      const historyEvents = runningRunId
        ? historyPageEvents.filter((event) => eventRunId(event) !== runningRunId)
        : historyPageEvents;
      const readSessionArtifact = bridge?.agent?.readSessionArtifact;
      const historyStreamEpoch = streamEpochRef.current;
      if (typeof readSessionArtifact === "function") {
        void hydrateSessionArtifactsOnLoad({
          sessionId,
          events: historyEvents,
          readArtifact: (sid, artifactId) => readSessionArtifact(sid, artifactId),
          autoZoom: false,
          isStillCurrent: () =>
            streamEpochRef.current === historyStreamEpoch &&
            token.sessionId === sessionId &&
            sessionGuard.stillCurrent(token),
        });
      }

      if (runningRun) {
        const parsed = runningRun.started_at ? Date.parse(runningRun.started_at) : NaN;
        ensureCachedRunStartedAt(runningRun.run_id, Number.isFinite(parsed) ? parsed : null);
        const snap = liveDeltaStore.getSnapshot();
        if (
          snap &&
          (snap.runId !== runningRun.run_id ||
            (snap.sessionId != null && snap.sessionId !== sessionId))
        ) {
          liveDeltaStore.setImmediate(null);
        }
        setActiveRunId(runningRun.run_id);
      } else {
        setActiveRunId(null);
        liveDeltaStore.setImmediate(null);
      }
    } catch (err) {
      setActionError(t("agent.workbench.historyLoadFailed"));
    } finally {
      if (sessionGuard.stillCurrent(token)) {
        setLoadingSessionHistory(false);
      }
    }
  }, [bridge?.agent, forcedSubscene, isFixtureMode, isRealDesktop, liveDeltaStore, sessionGuard, setActiveSessionId, t]);

  useEffect(() => {
    const readAttachment = bridge?.agent?.readSessionAttachment;
    if (isFixtureMode || !activeSessionId || isSyntheticAcpUiSessionId(activeSessionId) || !readAttachment) return;
    const pending: Array<{ sessionId: string; attachmentId: string; cacheKey: string }> = [];
    for (const ev of events) {
      if (ev.kind !== "message" || ev.payload?.role !== "user") continue;
      const ctx = ev.payload?.context;
      if (!ctx || typeof ctx !== "object") continue;
      const atts = (ctx as Record<string, unknown>).attachments;
      if (!Array.isArray(atts)) continue;
      for (const rawAtt of atts) {
        if (!rawAtt || typeof rawAtt !== "object") continue;
        const att = rawAtt as WireAgentAttachment;
        if (att.kind !== "image" || att.data_base64 || !att.attachment_id) continue;
        const cacheKey = `${activeSessionId}:${att.attachment_id}`;
        if (
          Object.prototype.hasOwnProperty.call(loadedAttachmentsByKeyRef.current, cacheKey) ||
          loadingAttachmentKeysRef.current.has(cacheKey)
        ) {
          continue;
        }
        loadingAttachmentKeysRef.current.add(cacheKey);
        pending.push({
          sessionId: activeSessionId,
          attachmentId: att.attachment_id,
          cacheKey,
        });
      }
    }
    if (pending.length === 0) return;

    const token = sessionGuard.capture();
    for (const item of pending) {
      void readAttachment(item.sessionId, item.attachmentId)
        .then((res) => {
          loadingAttachmentKeysRef.current.delete(item.cacheKey);
          if (!sessionGuard.stillCurrent(token) || token.sessionId !== item.sessionId) return;
          const b64 = (res?.data_base64 || "").trim();
          const value: string | "failed" = b64
            ? b64.startsWith("data:")
              ? b64
              : `data:${res.mime_type || "image/png"};base64,${b64}`
            : "failed";
          setLoadedAttachmentsByKey((prev) => {
            const next = { ...prev, [item.cacheKey]: value };
            const order = loadedAttachmentKeysOrderRef.current.filter((k) => k !== item.cacheKey);
            order.push(item.cacheKey);
            while (order.length > 64) {
              const oldest = order.shift();
              if (oldest) delete next[oldest];
            }
            loadedAttachmentKeysOrderRef.current = order;
            return next;
          });
        })
        .catch(() => {
          loadingAttachmentKeysRef.current.delete(item.cacheKey);
          if (!sessionGuard.stillCurrent(token) || token.sessionId !== item.sessionId) return;
          setLoadedAttachmentsByKey((prev) => ({
            ...prev,
            [item.cacheKey]: "failed",
          }));
        });
    }
  }, [activeSessionId, bridge?.agent?.readSessionAttachment, events, isFixtureMode, sessionGuard]);

  useEffect(() => {
    if (activeSessionId) {
      loadSessionHistory(activeSessionId);
    }
  }, [activeSessionId, loadSessionHistory]);

  // 轮询逻辑：活动 Run 期间每 1 秒 streamPoll 一次（配合 agent:stream-event 推送实时唤醒）
  const pollTriggerRef = useRef<(() => void) | null>(null);
  useEffect(() => {
    if (!activeRunId || !activeSessionId || isSyntheticAcpUiSessionId(activeSessionId) || !bridge?.agent || isFixtureMode) {
      pollTriggerRef.current = null;
      return;
    }

    let isPolling = false;
    let queuedPoll = false;

    const runPollOnce = async (checkRunsWhenIdle: boolean) => {
      if (isPolling) {
        queuedPoll = true;
        return;
      }
      isPolling = true;
      const token = sessionGuard.capture();
      const pollEpoch = streamEpochRef.current;
      if (lastFencedSessionIdRef.current !== activeSessionId) {
        lastFencedSessionIdRef.current = activeSessionId;
        threadLedger.recordSessionEntry(activeSessionId);
      }
      const pollRequestedAt = threadLedger.nextMonotonicStamp();
      try {
        const page = await bridge.agent!.streamPoll(activeSessionId, cursorRef.current);
        if (
          pollEpoch !== streamEpochRef.current ||
          token.sessionId !== activeSessionId ||
          !sessionGuard.stillCurrent(token)
        ) {
          return;
        }
        if (page.events.length > 0) {
          const pollMeta = (page as { ledger_meta?: SessionLedgerMeta | null }).ledger_meta ?? null;
          if (
            pollMeta?.abort_generation !== undefined &&
            pollMeta.abort_generation < threadLedger.getAbortGeneration(activeSessionId)
          ) {
            return;
          }
          if (pollMeta?.abort_generation !== undefined) {
            threadLedger.bumpAbortGeneration(activeSessionId, pollMeta.abort_generation);
          }
          if (pollMeta?.tombstoned_ids?.length) {
            threadLedger.addTombstones(pollMeta.tombstoned_ids, activeSessionId);
          }
          // Flush any pending streaming delta right before surfacing confirm/tool/terminal cards
          if (
            page.events.some(
              (e) =>
                e.kind === "confirm_card" ||
                e.kind === "tool_round" ||
                e.kind === "conclusion" ||
                e.kind === "error"
            )
          ) {
            liveDeltaStore.flush();
          }
          const hasErrorInBatch = page.events.some(
            (e) => e.kind === "error" && (e.payload as any)?.run_id === activeRunId
          );
          if (hasErrorInBatch) {
            const combinedForCheck = [
              ...(eventsSessionIdRef.current === activeSessionId ? eventsRef.current : []),
              ...page.events,
            ];
            capturePartialStreamOnTerminal(activeSessionId, activeRunId, combinedForCheck, "error");
          }
          cursorRef.current = page.cursor;
          const currentPollFence = threadLedger.getSessionEntryFence(activeSessionId);
          setEvents((prev) => {
            const reconciled = reconcileStreamEventsWithLedger(
              threadLedger,
              activeSessionId,
              prev,
              page.events,
              {
                requestedAt: pollRequestedAt,
                entryFenceMs: currentPollFence,
                mode: "incremental",
                ledgerMeta: pollMeta,
              }
            );
            if (reconciled.blocked) return prev;
            eventsSessionIdRef.current = activeSessionId;
            eventsRef.current = reconciled.events as AgentStreamEvent[];
            return reconciled.events as AgentStreamEvent[];
          });

          // 若本批事件已固化 message 或 conclusion，清空对应的临时增量缓冲
          if (
            page.events.some(
              (e) =>
                e.kind === "conclusion" ||
                e.kind === "error" ||
                (e.kind === "message" && (e.payload as any)?.role === "assistant")
            )
          ) {
            liveDeltaStore.setImmediate((prev) =>
              prev ? { ...prev, assistantText: "", thinkingStatus: "done" } : null
            );
          }

          const terminalEvent = page.events.find(
            (e) =>
              (e.kind === "conclusion" || e.kind === "error") &&
              (e.payload as any)?.run_id === activeRunId
          );
          if (terminalEvent) {
            const currentSel = resolveEffectiveModelSelection(
              channels,
              readSessionModelSelection(activeSessionId) ?? modelSelectionRef.current
            );
            const fallbackDefaultCh =
              channels.find((c) => c.is_default && c.key_ready) ??
              channels.find((c) => c.key_ready);
            const resolvedChId = currentSel?.channel_id ?? fallbackDefaultCh?.id;
            if (resolvedChId) {
              if (terminalEvent.kind === "conclusion") {
                setChannelHealth(resolvedChId, "ok");
              } else if (terminalEvent.kind === "error") {
                const payload = (terminalEvent.payload ?? {}) as {
                  code?: string;
                  message_zh?: string;
                };
                const errCode = String(payload.code || "");
                if (errCode.startsWith("model_") && errCode !== "model_truncated") {
                  setChannelHealth(
                    resolvedChId,
                    "error",
                    payload.message_zh || undefined
                  );
                }
              }
            }
            if (terminalEvent.kind === "conclusion") {
              setRetainedPartials((prev) => {
                if (!(activeRunId in prev)) return prev;
                const next = { ...prev };
                delete next[activeRunId];
                return next;
              });
            }
            liveDeltaStore.setImmediate(null);
            runThinkingStartedAtCache.delete(activeRunId);
            invalidateSubscriptionQuotaCache(resolvedChId);
            const hasPendingFollowUp =
              page.events.some((e) => String((e as { kind?: unknown }).kind) === "steer_follow_up_ready") ||
              steerQueueItemsRef.current.some((item) => item.channel === "follow_up");
            let updatedRuns = await bridge.agent!.runsList(activeSessionId);
            let chainedRun = updatedRuns.find(
              (r) => r.status === "running" && r.run_id !== activeRunId
            );
            if (!chainedRun && hasPendingFollowUp && terminalEvent.kind === "conclusion") {
              for (const delayMs of [150, 300]) {
                await new Promise((resolve) => setTimeout(resolve, delayMs));
                if (
                  pollEpoch !== streamEpochRef.current ||
                  !sessionGuard.stillCurrent(token)
                ) {
                  break;
                }
                updatedRuns = await bridge.agent!.runsList(activeSessionId);
                chainedRun = updatedRuns.find(
                  (r) => r.status === "running" && r.run_id !== activeRunId
                );
                if (chainedRun) break;
              }
            }
            if (
              pollEpoch === streamEpochRef.current &&
              sessionGuard.stillCurrent(token)
            ) {
              setRuns(updatedRuns);
              if (chainedRun) {
                setActiveRunId(chainedRun.run_id);
                const nextReqId = ++steerReqSeqRef.current;
                void agentRunSteerList(activeSessionId, chainedRun.run_id)
                  .then((remaining) => {
                    if (
                      nextReqId !== steerReqSeqRef.current ||
                      activeSessionIdRef.current !== activeSessionId
                    ) {
                      return;
                    }
                    setSteerQueueItems(remaining);
                  })
                  .catch(() => {});
              } else {
                setActiveRunId(null);
              }
            }
          }
        } else if (checkRunsWhenIdle) {
          const latestRuns = await bridge.agent!.runsList(activeSessionId);
          if (
            pollEpoch !== streamEpochRef.current ||
            !sessionGuard.stillCurrent(token)
          ) {
            return;
          }
          setRuns(latestRuns);
          const currentRun = latestRuns.find((r) => r.run_id === activeRunId);
          if (currentRun && currentRun.status !== "running") {
            capturePartialStreamOnTerminal(
              activeSessionId,
              activeRunId,
              eventsSessionIdRef.current === activeSessionId ? eventsRef.current : [],
              currentRun.status === "cancelled" ? "cancelled" : "error"
            );
            runThinkingStartedAtCache.delete(activeRunId);
            invalidateSubscriptionQuotaCache();
            setActiveRunId(null);
            liveDeltaStore.setImmediate(null);
          }
        }
      } catch {
        // 轮询异常不阻塞
      } finally {
        isPolling = false;
        if (queuedPoll) {
          queuedPoll = false;
          if (pollEpoch === streamEpochRef.current) {
            void runPollOnce(false);
          }
        }
      }
    };

    pollTriggerRef.current = () => {
      void runPollOnce(false);
    };

    const interval = setInterval(() => {
      void runPollOnce(true);
    }, 1500);

    return () => clearInterval(interval);
  }, [activeRunId, activeSessionId, bridge?.agent, isFixtureMode, liveDeltaStore, sessionGuard]);

  useEffect(() => {
    if (!activeRunId || !activeSessionId || isFixtureMode) {
      return;
    }
    const listenEpoch = streamEpochRef.current;

    const unsubStream = subscribeDesktopHostEvent<{ session_id?: string }>(
      "agent:stream-event",
      (payload) => {
        if (listenEpoch !== streamEpochRef.current) return;
        if (!payload || payload.session_id === activeSessionId) {
          pollTriggerRef.current?.();
        }
      }
    );

    const unsubDelta = subscribeDesktopHostEvent<AgentLiveDeltaPayload>(
      "agent:live-delta",
      (payload) => {
        if (listenEpoch !== streamEpochRef.current) return;
        if (!payload || payload.session_id !== activeSessionId || payload.run_id !== activeRunId) {
          return;
        }
        liveDeltaStore.applyDelta(payload, ensureCachedRunStartedAt);
      }
    );

    return () => {
      unsubStream();
      unsubDelta();
    };
  }, [activeRunId, activeSessionId, isFixtureMode, liveDeltaStore]);

  const settledRunIds = useMemo(() => {
    const set = new Set<string>();
    for (const r of runs) {
      if (r.run_id && r.status !== "running") {
        set.add(r.run_id);
      }
    }
    for (const rid of Object.keys(cancellingRunFrozenAt)) {
      if (rid) set.add(rid);
    }
    return set;
  }, [cancellingRunFrozenAt, runs]);

  // 分类事件流项（传入已终态与取消中 run_id，强制收敛任何未闭合 thinking / tool_round）
  const classifiedItems: StreamItem[] = useMemo(() => {
    return classifyStreamEvents(events, { settledRunIds });
  }, [events, settledRunIds]);

  const exportedFilesByReplyIndex = useMemo(
    () => exportedFilesByFinalReply(classifiedItems),
    [classifiedItems],
  );

  const sessionExportedFiles = useMemo(() => {
    const seen = new Set<string>();
    const out: Array<(typeof EMPTY_EXPORTED_FILES)[number]> = [];
    for (const list of exportedFilesByReplyIndex.values()) {
      for (const file of list) {
        if (!file.path || seen.has(file.path)) continue;
        seen.add(file.path);
        out.push(file);
      }
    }
    return out;
  }, [exportedFilesByReplyIndex]);

  // 记录所有已被 confirm_card 或 plan_card 消费的 plan_id，防止 progress_card 产生冗余「状态：执行中/已完成」行
  const allConfirmPlanIds = useMemo(() => {
    const set = new Set<string>();
    for (const item of classifiedItems) {
      if (item.kind === "confirm_card") {
        set.add(item.plan_id);
      }
    }
    return set;
  }, [classifiedItems]);

  const allPlanCardIds = useMemo(() => {
    const set = new Set<string>();
    for (const item of classifiedItems) {
      if (item.kind === "plan_card") {
        set.add(item.plan_id);
      }
    }
    return set;
  }, [classifiedItems]);

  // 统计每个 plan_id 关联的所有 progress_card 的 created_task_ids 并集
  const createdTaskIdsByPlan = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const item of classifiedItems) {
      if (
        item.kind === "progress_card" &&
        item.plan_id &&
        Array.isArray(item.created_task_ids)
      ) {
        const list = map.get(item.plan_id) || [];
        for (const tid of item.created_task_ids) {
          if (typeof tid === "string" && !list.includes(tid)) {
            list.push(tid);
          }
        }
        map.set(item.plan_id, list);
      }
    }
    return map;
  }, [classifiedItems]);

  // Owner 决策 2026-11-16：回复底栏模型用量直接展示本轮汇总（usage_total），不再逐次读取或展开第 1/2 次子调用明细
  const usageTotalByRun = useMemo(() => {
    const map = new Map<string, AgentRunSummary["usage_total"]>();
    for (const run of runs) map.set(run.run_id, run.usage_total ?? null);
    return map;
  }, [runs]);

  const batchLabelsById = useMemo(() => {
    const labels: Record<string, string> = {};
    let pendingResourceName: string | null = null;
    for (const ev of events) {
      const p = (ev.payload || {}) as Record<string, unknown>;
      if (ev.kind === "plan_card" && Array.isArray(p.steps)) {
        for (const st of p.steps) {
          if (st && typeof st === "object") {
            const disc = (st as Record<string, unknown>).disclosure;
            if (disc && typeof disc === "object") {
              const rid = (disc as Record<string, unknown>).resource_id;
              if (typeof rid === "string" && sourceNames?.[rid]) {
                pendingResourceName = sourceNames[rid];
              }
            }
          }
        }
      }
      const rawBid =
        typeof p.batch_id === "string"
          ? p.batch_id.trim()
          : typeof p.search_batch_id === "string"
            ? p.search_batch_id.trim()
            : "";
      if (rawBid) {
        const rid = typeof p.resource_id === "string" ? p.resource_id.trim() : "";
        const normalizedDs = canonicalAgentDatasetShortName(
          rid || null,
          [],
          sourceNames,
          (rid && sourceNames?.[rid]) || pendingResourceName || null
        );
        const dsName =
          normalizedDs !== "检索批次"
            ? normalizedDs
            : (rid && sourceNames?.[rid]) || pendingResourceName || "";
        const cnt =
          typeof p.result_count === "number"
            ? p.result_count
            : typeof p.total_count === "number"
              ? p.total_count
              : null;
        if (dsName && cnt !== null) {
          labels[rawBid] = t("agent.workbench.batchScenesLabel", { name: dsName, count: cnt });
        } else if (dsName && !labels[rawBid]) {
          labels[rawBid] = dsName;
        }
      }
    }
    for (const b of effectiveBatchCollection.batches) {
      if (!labels[b.batchId]) {
        const shortName = resolveAgentBatchShortName(b, sourceNames);
        const cnt = Math.max(b.totalCount, b.scenes.length);
        labels[b.batchId] =
          cnt > 0
            ? t("agent.workbench.batchScenesLabel", { name: shortName, count: cnt })
            : shortName;
      }
    }
    return labels;
  }, [events, sourceNames, effectiveBatchCollection.batches, t]);
  const lastTerminalIdxByRunId = useMemo(() => {
    const map = new Map<string, number>();
    for (let i = 0; i < classifiedItems.length; i++) {
      const item = classifiedItems[i];
      if (
        (item.kind === "conclusion" ||
          item.kind === "error" ||
          (item.kind === "message" && item.role === "assistant")) &&
        item.run_id
      ) {
        map.set(item.run_id, i);
      }
    }
    return map;
  }, [classifiedItems]);

  // 记录已存在独立非空 StreamThinkingItem 的 run_id，避免结论卡重复渲染第二条思考标题
  const runsWithStandaloneThinkingCard = useMemo(() => {
    const set = new Set<string>();
    for (const item of classifiedItems) {
      if (item.kind === "thinking" && item.run_id && item.text.trim().length > 0) {
        set.add(item.run_id);
      }
    }
    return set;
  }, [classifiedItems]);

  // 每个 run 下已存在独立思考块的归一化文本集合，用于中间正文内联推理的精确去重：
  // 只有当内联 thinking_text 与某条已存在的独立思考块文本一致时才抑制内联重复，
  // 绝不因同 run 存在任意独立思考块就压掉其它步骤独有的内联推理（每步推理都要保留）。
  const standaloneThinkingTextsByRunId = useMemo(() => {
    const map = new Map<string, Set<string>>();
    for (const item of classifiedItems) {
      if (item.kind === "thinking" && item.run_id && item.text.trim().length > 0) {
        const set = map.get(item.run_id) ?? new Set<string>();
        set.add(normalizeInlineReasoning(item.text));
        map.set(item.run_id, set);
      }
    }
    return map;
  }, [classifiedItems]);

  // 检测尚未回答且未在本机被动关闭的最后一张 ask_user_question 卡（停靠在输入框上方）
  const questionStateKey = useCallback(
    (item: { run_id?: string | null; seq: number; question_zh: string }, idx: number) =>
      `${activeSessionId || "local"}:${item.run_id || "run"}:${item.seq || idx}:${item.question_zh}`,
    [activeSessionId]
  );

  const pendingQuestionInfo = useMemo(() => {
    if (forcedSubscene) return null;
    for (let i = classifiedItems.length - 1; i >= 0; i--) {
      const it = classifiedItems[i];
      if (it.kind === "message" && it.role === "user") break;
      if (it.kind === "question_card") {
        const status = it.status ?? "waiting";
        if (status !== "waiting") continue;
        if (!isFixtureMode && (!activeRunId || it.run_id !== activeRunId)) {
          continue;
        }
        const key = questionStateKey(it, i);
        if (answeredQuestionByKey[key]) {
          continue;
        }
        return { idx: i, key, item: it };
      }
    }
    return null;
  }, [
    activeRunId,
    answeredQuestionByKey,
    classifiedItems,
    forcedSubscene,
    isFixtureMode,
    questionStateKey,
  ]);

  const activeRunParkedForConfirm = useMemo(() => {
    if (!activeRunId) return false;
    return classifiedItems.some((item, idx) => {
      if (item.kind !== "confirm_card" && item.kind !== "plan_card") return false;
      if (item.run_id !== activeRunId) return false;
      if (item.auto_executed || item.approval?.decision !== "manual") return false;
      return findTerminalProgressForPlan(classifiedItems.slice(idx + 1), item.plan_id) === null;
    });
  }, [activeRunId, classifiedItems]);

  const activeRunParkedForQuestion = Boolean(
    pendingQuestionInfo && activeRunId && pendingQuestionInfo.item.run_id === activeRunId
  );
  const activeRunParkedForAcpQuestion = Boolean(
    activeRunId && acpQuestions.some((q) => q.status === "pending" && q.event.expectsResponse)
  );
  const activeRunParked = Boolean(
    activeRunId &&
      (activeRunParkedForConfirm || activeRunParkedForQuestion || activeRunParkedForAcpQuestion)
  );
  const activeRunCancelling = Boolean(
    activeRunId && cancellingRunFrozenAt[activeRunId] !== undefined
  );

  // 记录每个运行在确认/问答挂起期间的暂停区间，确保外层计时器在挂起时立刻暂停且不计入发呆时间；
  // 并在 run 终止、取消或被新消息替换时立即结算旧 run 的未闭合暂停区间
  useEffect(() => {
    const nowMs = Date.now();
    const terminalEndMsByRun = new Map<string, number>();
    for (const r of runs) {
      if (r.status === "running" && !r.ended_at) continue;
      const parsedEnd = r.ended_at ? Date.parse(r.ended_at) : NaN;
      terminalEndMsByRun.set(
        r.run_id,
        Number.isFinite(parsedEnd) && parsedEnd > 0 ? parsedEnd : nowMs
      );
    }
    setParkedClockByRun((prev) => {
      const next = reconcileParkedClockLedger(prev, {
        activeRunId,
        activeRunParked,
        nowMs,
        terminalEndMsByRun,
        frozenAtMsByRun: cancellingRunFrozenAt,
      });
      if (next !== prev) {
        saveParkedClockCache(next);
      }
      return next;
    });
  }, [activeRunId, activeRunParked, cancellingRunFrozenAt, runs]);

  // 当后端 runs 确认某 run 已离开 running 后清理取消冻结标记
  useEffect(() => {
    setCancellingRunFrozenAt((prev) => {
      const keys = Object.keys(prev);
      if (keys.length === 0) return prev;
      let changed = false;
      const next: Record<string, number> = {};
      for (const rid of keys) {
        const runRow = runs.find((r) => r.run_id === rid);
        const stillActive = rid === activeRunId || runRow?.status === "running";
        if (stillActive) {
          next[rid] = prev[rid];
        } else {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [activeRunId, runs]);

  const composerActivelyBusy =
    Boolean(activeRunId) && !activeRunParked && !activeRunCancelling;

  // 当部分模型（如内建思考不外吐 <think> 的模型）未写入 thinking_ms 时，按本轮运行耗时减去工具等待耗时回退展示顶部思考耗时
  const turnDurationMsByRun = useMemo(() => {
    const toolMsByRun = new Map<string, number>();
    for (const item of classifiedItems) {
      if (item.kind === "tool_group" && item.run_id) {
        let sum = toolMsByRun.get(item.run_id) ?? 0;
        for (const r of item.rounds) {
          if (typeof r.duration_ms === "number" && Number.isFinite(r.duration_ms) && r.duration_ms > 0) {
            sum += r.duration_ms;
          }
        }
        toolMsByRun.set(item.run_id, sum);
      }
    }
    const map = new Map<string, number>();
    for (const run of runs) {
      if (!run.started_at || !run.ended_at) continue;
      const endMs = Date.parse(run.ended_at);
      const elapsed = endMs - Date.parse(run.started_at);
      if (!Number.isFinite(elapsed) || elapsed <= 0) continue;
      const toolMs = toolMsByRun.get(run.run_id) ?? 0;
      const p = parkedClockByRun[run.run_id];
      const openPauseMs =
        p && p.pauseStartedAtMs !== null && Number.isFinite(endMs)
          ? Math.max(0, endMs - p.pauseStartedAtMs)
          : 0;
      const pausedMs = (p?.pausedAccumMs ?? 0) + openPauseMs;
      map.set(run.run_id, Math.max(100, elapsed - toolMs - pausedMs));
    }
    return map;
  }, [classifiedItems, parkedClockByRun, runs]);

  // 整轮端到端总工作时长（严格保留运行真实壁钟 elapsed，不被较短的单个 thinking_ms 倒退覆盖）
  const wallClockTurnMsByRun = useMemo(() => {
    const map = new Map<string, number>();
    for (const run of runs) {
      if (!run.started_at || !run.ended_at) continue;
      const startMs = Date.parse(run.started_at);
      const endMs = Date.parse(run.ended_at);
      if (Number.isFinite(startMs) && Number.isFinite(endMs) && endMs > startMs) {
        map.set(run.run_id, Math.max(100, endMs - startMs));
      }
    }
    return map;
  }, [runs]);

  const activeRunStartedAtMs = useMemo(() => {
    if (!activeRunId) return null;
    const activeRunRow = runs.find((r) => r.run_id === activeRunId);
    const parsedRunStart = activeRunRow?.started_at ? Date.parse(activeRunRow.started_at) : NaN;
    let earliestItemStart: number | null = null;
    for (const item of classifiedItems) {
      if (
        item.kind === "thinking" &&
        item.run_id === activeRunId &&
        typeof item.started_at_ms === "number" &&
        item.started_at_ms > 0
      ) {
        earliestItemStart =
          earliestItemStart === null ? item.started_at_ms : Math.min(earliestItemStart, item.started_at_ms);
      }
    }
    const deltaSnap = liveDeltaStore.getSnapshot();
    const deltaStart =
      deltaSnap?.runId === activeRunId &&
      (!deltaSnap.sessionId || deltaSnap.sessionId === activeSessionId)
        ? deltaSnap.startedAtMs
        : null;
    const candidate =
      (Number.isFinite(parsedRunStart) && parsedRunStart > 0 ? parsedRunStart : null) ??
      earliestItemStart ??
      deltaStart;
    return ensureCachedRunStartedAt(activeRunId, candidate);
  }, [activeRunId, activeSessionId, classifiedItems, liveDeltaStore, runs]);

  // 轮次级统一总工作过程时间线：
  // - 外层总计（工作中 / 已工作 X.X 秒）：记录整轮从开始到完成的实际端到端耗时，不再被单个思考耗时覆盖导致倒退；
  // - 内层思考块（思考 · 持续了 X.X 秒）：每个思考块独立可展开/收起，思考中展开、完成后按工作步骤显示设置自动收起或保留展开。
  const turnProcessMeta = useMemo(() => {
    const byItemIdx = new Map<
      number,
      {
        turnKey: string;
        isActive: boolean;
        isPaused: boolean;
        isCancelling: boolean;
        pausedAccumMs: number;
        pauseStartedAtMs: number | null;
        frozenAtMs: number | null;
        isExpanded: boolean;
        isFirst: boolean;
        startedAtMs: number | null;
        durationMs: number;
        toolStepCount: number;
        runningToolHint: string | null;
      }
    >();
    const processGroupByFirstIdx = new Map<
      number,
      {
        turnKey: string;
        isActive: boolean;
        isPaused: boolean;
        isCancelling: boolean;
        pausedAccumMs: number;
        pauseStartedAtMs: number | null;
        frozenAtMs: number | null;
        isExpanded: boolean;
        startedAtMs: number | null;
        durationMs: number;
        toolStepCount: number;
        runningToolHint: string | null;
        latestActionSummary: string | null;
        itemIndices: number[];
        leadingInlineThinking: { text: string; durationMs: number | null } | null;
        trailingInlineThinking: { text: string; durationMs: number | null } | null;
        ownsActiveLiveDelta: boolean;
        hasLiveClassifiedThinking: boolean;
        activeTurnRunId: string | null;
        isContinuation: boolean;
      }
    >();
    const nonFirstCollapsibleSet = new Set<number>();
    const turnHasProcessBlockByItemIdx = new Set<number>();
    const byRunId = new Map<
      string,
      {
        isActive: boolean;
        isPaused: boolean;
        isCancelling: boolean;
        pausedAccumMs: number;
        pauseStartedAtMs: number | null;
        frozenAtMs: number | null;
        startedAtMs: number | null;
        durationMs: number;
      }
    >();
    const suppressedConclusionIndices = new Set<number>();
    const keepInlineThinkingIndices = new Set<number>();
    const suppressedDuplicateTerminalIndices = new Set<number>();
    const finalReplyIdxByItemIdx = new Map<number, number>();
    const renderItemIndices: number[] = [];
    const activeRunIdsWithHeader = new Set<string>();
    const collapsedActiveRunIds = new Set<string>();
    if (forcedSubscene || classifiedItems.length === 0) {
      return {
        byItemIdx,
        processGroupByFirstIdx,
        nonFirstCollapsibleSet,
        turnHasProcessBlockByItemIdx,
        byRunId,
        suppressedConclusionIndices,
        keepInlineThinkingIndices,
        suppressedDuplicateTerminalIndices,
        finalReplyIdxByItemIdx,
        renderItemIndices: classifiedItems.map((_, idx) => idx),
        activeRunIdsWithHeader,
        collapsedActiveRunIds,
      };
    }

    const turnRanges: Array<{ start: number; end: number }> = [];
    let currentStart = 0;
    for (let i = 0; i < classifiedItems.length; i++) {
      const it = classifiedItems[i];
      if (it.kind === "message" && it.role === "user" && i > currentStart) {
        turnRanges.push({ start: currentStart, end: i - 1 });
        currentStart = i;
      }
    }
    turnRanges.push({ start: currentStart, end: classifiedItems.length - 1 });

    for (const range of turnRanges) {
      const turnRunIds = new Set<string>();
      for (let i = range.start; i <= range.end; i++) {
        const rid = (classifiedItems[i] as { run_id?: string }).run_id;
        if (rid) turnRunIds.add(rid);
      }
      const isTurnActive =
        (activeRunId !== null && turnRunIds.has(activeRunId)) ||
        runs.some((r) => r.status === "running" && turnRunIds.has(r.run_id));
      const hasTerminalFailure =
        classifiedItems
          .slice(range.start, range.end + 1)
          .some((item) => item.kind === "error" || item.kind === "stop_all") ||
        runs.some(
          (r) =>
            turnRunIds.has(r.run_id) &&
            (r.status === "failed" || r.status === "cancelled")
        );

      const questionIndices: number[] = [];
      for (let i = range.start; i <= range.end; i++) {
        if (classifiedItems[i].kind === "question_card") {
          questionIndices.push(i);
        }
      }
      const hasQuestionInTurn = questionIndices.length > 0;
      const lastQuestionIdx = hasQuestionInTurn ? questionIndices[questionIndices.length - 1] : -1;

      // 完成态按事件顺序选择最后一条终态：混合 message/conclusion 终态可能分别到达。
      // 同文终态保留结论表示以保留 claims 与引用核验元数据；运行中只把已到达的 conclusion 视作终态。
      // 若本轮存在 question_card，任何 idx <= lastQuestionIdx 的提问前口播/结论均不得被选为整轮 finalReplyIdx。
      const terminalReplyIndices: number[] = [];
      let activeConclusionIdx = -1;
      for (let i = range.start; i <= range.end; i++) {
        const it = classifiedItems[i];
        if (
          it.kind === "conclusion" ||
          (it.kind === "message" && it.role === "assistant")
        ) {
          terminalReplyIndices.push(i);
          if (it.kind === "conclusion") activeConclusionIdx = i;
        }
      }
      const postQuestionTerminalIndices =
        lastQuestionIdx >= 0
          ? terminalReplyIndices.filter((i) => i > lastQuestionIdx)
          : terminalReplyIndices;
      const activePostQuestionConclusionIdx =
        lastQuestionIdx >= 0
          ? activeConclusionIdx > lastQuestionIdx
            ? activeConclusionIdx
            : -1
          : activeConclusionIdx;
      let finalReplyIdx = isTurnActive
        ? activePostQuestionConclusionIdx
        : (postQuestionTerminalIndices.at(-1) ?? -1);
      if (!isTurnActive && finalReplyIdx >= 0) {
        const selectedFinalText = terminalReplyText(classifiedItems[finalReplyIdx]);
        if (selectedFinalText !== null) {
          for (let i = postQuestionTerminalIndices.length - 1; i >= 0; i--) {
            const candidateIdx = postQuestionTerminalIndices[i];
            const candidate = classifiedItems[candidateIdx];
            if (
              candidate.kind === "conclusion" &&
              normalizeTerminalReplyText(candidate.text) ===
                normalizeTerminalReplyText(selectedFinalText)
            ) {
              finalReplyIdx = candidateIdx;
              break;
            }
          }
        }
      }
      // 异常/取消回合保护：若候选终稿是在工具调用、后续思考或提问卡之前发出的中间口播 message，
      // 严禁将其误判为最终回答脱离工作过程树，必须一并收纳进 <TurnWorkProcessTree>。
      if (
        !isTurnActive &&
        hasTerminalFailure &&
        finalReplyIdx >= 0 &&
        classifiedItems[finalReplyIdx].kind === "message"
      ) {
        let hasSubsequentProcessAfterCandidate = false;
        for (let j = finalReplyIdx + 1; j <= range.end; j++) {
          const afterIt = classifiedItems[j];
          if (
            afterIt.kind === "thinking" ||
            afterIt.kind === "tool_group" ||
            afterIt.kind === "plan_card" ||
            afterIt.kind === "question_card"
          ) {
            hasSubsequentProcessAfterCandidate = true;
            break;
          }
        }
        if (hasSubsequentProcessAfterCandidate) {
          finalReplyIdx = -1;
        }
      }
      const finalReplyText =
        finalReplyIdx >= 0 ? terminalReplyText(classifiedItems[finalReplyIdx]) : null;
      for (const terminalIdx of terminalReplyIndices) {
        if (terminalIdx === finalReplyIdx) continue;
        const terminalText = terminalReplyText(classifiedItems[terminalIdx]);
        if (
          finalReplyText !== null &&
          terminalText !== null &&
          normalizeTerminalReplyText(terminalText) === normalizeTerminalReplyText(finalReplyText)
        ) {
          suppressedDuplicateTerminalIndices.add(terminalIdx);
        }
      }
      for (let i = range.start; i <= range.end; i++) {
        if (finalReplyIdx >= 0) finalReplyIdxByItemIdx.set(i, finalReplyIdx);
      }
      // 渲染顺序以“完整过程 → 唯一终稿”为准，而不是事件到达顺序；迟到工具/结论不能
      // 把过程挤到终稿之后。失败/取消卡是回合的显示边界，此前正文不能重排到终止卡之后。
      // 用户消息仍留在本轮起点，其他项目保持原有相对顺序。
      if (hasTerminalFailure) {
        for (let i = range.start; i <= range.end; i++) {
          renderItemIndices.push(i);
        }
      } else {
        for (let i = range.start; i <= range.end; i++) {
          if (i !== finalReplyIdx) renderItemIndices.push(i);
        }
        if (finalReplyIdx >= 0) renderItemIndices.push(finalReplyIdx);
      }

      const collapsibleIndices: number[] = [];
      // 工具调用前模型输出的过渡性正文（同轮、非最终回答）：先单独收集，
      // 待确认本轮存在工作步骤（工具/思考/计划）后，再按时间顺序统一折入工作过程时间线，
      // 避免每个过渡正文都渲染成带重复 [复制][重试] 操作栏的独立气泡。
      const intermediateAssistantReplyIndices: number[] = [];
      const intermediateConclusionIndices: number[] = [];
      let hasProcessItem = false;
      let hasStandaloneThinking = false;
      let toolStepCount = 0;
      let sumThinkingMs = 0;
      let sumToolMs = 0;
      let startedAtMs: number | null = null;
      let runningToolHint: string | null = null;

      for (let i = range.start; i <= range.end; i++) {
        const it = classifiedItems[i];
        if (it.kind === "thinking") {
          hasProcessItem = true;
          hasStandaloneThinking = true;
          collapsibleIndices.push(i);
          if (typeof it.started_at_ms === "number" && it.started_at_ms > 0) {
            startedAtMs = startedAtMs === null ? it.started_at_ms : Math.min(startedAtMs, it.started_at_ms);
          }
          if (typeof it.thinking_ms === "number" && it.thinking_ms > 0) {
            sumThinkingMs += it.thinking_ms;
          }
        } else if (it.kind === "tool_group") {
          hasProcessItem = true;
          collapsibleIndices.push(i);
          for (const round of it.rounds) {
            const rec = round as unknown as { calls?: unknown[] };
            toolStepCount += Array.isArray(rec.calls) ? Math.max(1, rec.calls.length) : 1;
            if (typeof round.duration_ms === "number" && round.duration_ms > 0) {
              sumToolMs += round.duration_ms;
            }
            if (round.status === "running") {
              runningToolHint = resolveAgentToolDisplayName(round.tool_id);
            }
          }
        } else if (it.kind === "plan_card") {
          hasProcessItem = true;
          collapsibleIndices.push(i);
          if (!runningToolHint) {
            const activePlanStep = it.steps.find((st) => st.status === "running");
            if (activePlanStep) {
              runningToolHint =
                locale === "zh-CN"
                  ? activePlanStep.label_zh || resolveAgentToolDisplayName(activePlanStep.tool_id)
                  : resolveAgentToolDisplayName(activePlanStep.tool_id);
            }
          }
        } else if (
          it.kind === "progress_card" &&
          !allConfirmPlanIds.has(it.plan_id) &&
          !allPlanCardIds.has(it.plan_id)
        ) {
          collapsibleIndices.push(i);
        } else if (
          it.kind === "message" &&
          it.role === "assistant" &&
          i !== finalReplyIdx
        ) {
          // 中间过渡正文一律先收集，是否折入时间线在其后按 hasProcessItem 与 foldedReplies 判定：
          // 「仅最终回答」(final_only，默认) 折入时间线，折叠态外层只保留唯一最终回答及其唯一操作栏；
          // 「全部回复」(all) 则由用户显式选择，仍然在时间线外逐条展示中间回复。
          intermediateAssistantReplyIndices.push(i);
        } else if (it.kind === "conclusion") {
          if (i !== finalReplyIdx && !suppressedDuplicateTerminalIndices.has(i)) {
            intermediateConclusionIndices.push(i);
          }
          if (
            i === finalReplyIdx &&
            typeof it.thinking_ms === "number" &&
            it.thinking_ms > 0 &&
            !hasStandaloneThinking
          ) {
            sumThinkingMs += it.thinking_ms;
          }
        }
      }

      // 非选中的不同结论仍是有效内容：默认折入工作过程，展开后可查看；显式「全部回复」
      // 则保留在时间线外。无论哪种展示，都不再给它第二套结束操作栏。
      if (hasProcessItem && foldedReplies !== "all") {
        for (const conclusionIdx of intermediateConclusionIndices) {
          if (!collapsibleIndices.includes(conclusionIdx)) {
            collapsibleIndices.push(conclusionIdx);
            const conclusionItem = classifiedItems[conclusionIdx];
            if (
              conclusionItem.kind === "conclusion" &&
              !(
                typeof conclusionItem.thinking_text === "string" &&
                conclusionItem.thinking_text.trim().length > 0
              )
            ) {
              suppressedConclusionIndices.add(conclusionIdx);
            }
          }
        }
      }

      // 本轮若存在真实工作步骤（工具调用 / 思考 / 计划卡），把工具调用前的过渡正文
      // 也纳入同一条工作过程时间线；无工作步骤的纯文本轮次保持原样，不做伪折叠。
      if (hasProcessItem && intermediateAssistantReplyIndices.length > 0) {
        for (const replyIdx of intermediateAssistantReplyIndices) {
          const replyItem = classifiedItems[replyIdx];
          if (
            replyItem.kind === "message" &&
            !suppressedDuplicateTerminalIndices.has(replyIdx) &&
            shouldFoldIntermediateReplyToTrace({
              role: replyItem.role,
              isFinalReply: replyIdx === finalReplyIdx,
              hasProcessItem,
              foldedReplies,
            }) &&
            !collapsibleIndices.includes(replyIdx)
          ) {
            collapsibleIndices.push(replyIdx);
            if (
              typeof replyItem.thinking_ms === "number" &&
              replyItem.thinking_ms > 0 &&
              (!replyItem.thinking_text ||
                !standaloneThinkingTextsByRunId
                  .get(replyItem.run_id)
                  ?.has(normalizeInlineReasoning(replyItem.thinking_text)))
            ) {
              sumThinkingMs += replyItem.thinking_ms;
            }
          }
        }
        collapsibleIndices.sort((a, b) => a - b);
      }
      if (intermediateConclusionIndices.length > 0) {
        collapsibleIndices.sort((a, b) => a - b);
      }

      if (isTurnActive && !hasProcessItem) continue;
      if (collapsibleIndices.length === 0) continue;

      let runMinStartMs: number | null = null;
      let runMaxEndMs: number | null = null;
      for (const r of runs) {
        if (!turnRunIds.has(r.run_id)) continue;
        if (r.started_at) {
          const parsedStart = Date.parse(r.started_at);
          if (Number.isFinite(parsedStart) && parsedStart > 0) {
            runMinStartMs = runMinStartMs === null ? parsedStart : Math.min(runMinStartMs, parsedStart);
          }
        }
        if (r.ended_at) {
          const parsedEnd = Date.parse(r.ended_at);
          if (Number.isFinite(parsedEnd) && parsedEnd > 0) {
            runMaxEndMs = runMaxEndMs === null ? parsedEnd : Math.max(runMaxEndMs, parsedEnd);
          }
        }
      }
      if (runMinStartMs !== null) {
        startedAtMs = startedAtMs === null ? runMinStartMs : Math.min(startedAtMs, runMinStartMs);
      }
      if (startedAtMs === null && activeRunId && turnRunIds.has(activeRunId)) {
        startedAtMs = activeRunStartedAtMs;
      }

      let pausedAccumMs = 0;
      let pauseStartedAtMs: number | null = null;
      let frozenAtMs: number | null = null;
      const turnPauseIntervals: ParkedPauseInterval[] = [];
      for (const rid of turnRunIds) {
        const p = parkedClockByRun[rid];
        if (p) {
          pausedAccumMs += p.pausedAccumMs;
          if (Array.isArray(p.intervals) && p.intervals.length > 0) {
            for (const iv of p.intervals) {
              if (iv.endMs !== null) {
                turnPauseIntervals.push(iv);
              }
            }
          }
          if (p.pauseStartedAtMs !== null) {
            const runRow = runs.find((r) => r.run_id === rid);
            const runEndMs = runRow?.ended_at ? Date.parse(runRow.ended_at) : NaN;
            const isRunTerminal =
              !isTurnActive ||
              (runRow !== undefined && (runRow.status !== "running" || Boolean(runRow.ended_at))) ||
              rid !== activeRunId;
            if (isRunTerminal) {
              const closeAtMs =
                Number.isFinite(runEndMs) && runEndMs > 0
                  ? runEndMs
                  : runMaxEndMs !== null
                    ? runMaxEndMs
                    : cancellingRunFrozenAt[rid] ?? Date.now();
              pausedAccumMs += Math.max(0, closeAtMs - p.pauseStartedAtMs);
              turnPauseIntervals.push({ startMs: p.pauseStartedAtMs, endMs: closeAtMs });
            } else {
              pauseStartedAtMs =
                pauseStartedAtMs === null
                  ? p.pauseStartedAtMs
                  : Math.min(pauseStartedAtMs, p.pauseStartedAtMs);
            }
          }
        }
        const f = cancellingRunFrozenAt[rid];
        if (typeof f === "number" && f > 0) {
          frozenAtMs = frozenAtMs === null ? f : Math.min(frozenAtMs, f);
        }
      }
      const isTurnCancelling = frozenAtMs !== null;
      const isTurnParked =
        isTurnActive &&
        !isTurnCancelling &&
        activeRunId !== null &&
        turnRunIds.has(activeRunId) &&
        (activeRunParkedForConfirm || activeRunParkedForQuestion);
      const effectiveTurnActive = isTurnActive && !isTurnParked && !isTurnCancelling;

      let durationMs = 0;
      if (runMinStartMs !== null && runMaxEndMs !== null && runMaxEndMs > runMinStartMs) {
        durationMs = Math.max(100, runMaxEndMs - runMinStartMs - pausedAccumMs);
      } else {
        let sumRunWallMs = 0;
        for (const rid of turnRunIds) {
          const d = wallClockTurnMsByRun.get(rid);
          if (typeof d === "number" && d > 0) {
            sumRunWallMs += d;
          }
        }
        if (sumRunWallMs > 0) {
          durationMs = Math.max(100, sumRunWallMs - pausedAccumMs);
        }
      }
      const componentDurationMs = sumThinkingMs + sumToolMs;
      if (componentDurationMs > durationMs) {
        durationMs = componentDurationMs;
      }
      if (durationMs <= 0) {
        for (const rid of turnRunIds) {
          const d = turnDurationMsByRun.get(rid);
          if (typeof d === "number" && d > 0) {
            durationMs = Math.max(durationMs, d);
          }
        }
      }

      const hasSubsequentUserInput = range.end < classifiedItems.length - 1;

      // 按 question_card 边界切分工作过程时间线，保证用户回答后的所有思考、工具步骤与回复
      // 严格按时间顺序渲染在已回答提问卡的下方，绝不折叠回提问卡上方。
      const segments: number[][] = [];
      if (!hasQuestionInTurn) {
        segments.push([...collapsibleIndices]);
      } else {
        let curSeg: number[] = [];
        let qCursor = 0;
        for (const cIdx of collapsibleIndices) {
          while (qCursor < questionIndices.length && questionIndices[qCursor] < cIdx) {
            if (curSeg.length > 0) {
              segments.push(curSeg);
              curSeg = [];
            }
            qCursor += 1;
          }
          curSeg.push(cIdx);
        }
        if (curSeg.length > 0) {
          segments.push(curSeg);
        }
      }

      const lastSeg = segments[segments.length - 1] ?? [];
      const lastSegAfterAllQuestions = !hasQuestionInTurn || (lastSeg.length > 0 && lastSeg[0] > lastQuestionIdx);

      let leadingInlineThinking: { text: string; durationMs: number | null } | null = null;
      let trailingInlineThinking: { text: string; durationMs: number | null } | null = null;
      let finalReplyKeepsOwnThinking = false;
      if (finalReplyIdx >= 0) {
        const finalIt = classifiedItems[finalReplyIdx];
        const rawFinalThinking =
          (finalIt.kind === "conclusion" || finalIt.kind === "message") &&
          typeof finalIt.thinking_text === "string"
            ? finalIt.thinking_text.trim()
            : "";
        const isDuplicateStandalone =
          (finalIt.kind === "conclusion" || finalIt.kind === "message") &&
          rawFinalThinking.length > 0 &&
          Boolean(
            standaloneThinkingTextsByRunId
              .get(finalIt.run_id)
              ?.has(normalizeInlineReasoning(rawFinalThinking))
          );
        if (!lastSegAfterAllQuestions && rawFinalThinking.length > 0 && !isDuplicateStandalone) {
          // 提问卡下方没有新的 TurnWorkProcessTree 分段承载该终稿内联思考时，
          // 保留终稿自身的 <AgentThinkingCard>（不压制、不塞回提问卡上方）。
          finalReplyKeepsOwnThinking = true;
          keepInlineThinkingIndices.add(finalReplyIdx);
        } else {
          if (finalIt.kind === "conclusion") {
            suppressedConclusionIndices.add(finalReplyIdx);
          }
          if (
            (finalIt.kind === "conclusion" || finalIt.kind === "message") &&
            rawFinalThinking.length > 0 &&
            !isDuplicateStandalone
          ) {
            const node = {
              text: finalIt.thinking_text as string,
              durationMs: typeof finalIt.thinking_ms === "number" ? finalIt.thinking_ms : null,
            };
            if (!hasStandaloneThinking && intermediateAssistantReplyIndices.length === 0) {
              leadingInlineThinking = node;
            } else {
              trailingInlineThinking = node;
            }
          }
        }
      }

      for (let i = range.start; i <= range.end; i++) {
        if (i === finalReplyIdx && finalReplyKeepsOwnThinking) continue;
        turnHasProcessBlockByItemIdx.add(i);
      }

      const effectiveLeadingInlineThinking = lastSegAfterAllQuestions ? leadingInlineThinking : null;
      const effectiveTrailingInlineThinking = lastSegAfterAllQuestions ? trailingInlineThinking : null;

      segments.forEach((segIndices, segIdx) => {
        if (segIndices.length === 0) return;
        const isLastSegment = segIdx === segments.length - 1;
        const segFirstIdx = segIndices[0];
        const segIsAfterLastQuestion = !hasQuestionInTurn || segFirstIdx > lastQuestionIdx;
        const segKey = segIdx === 0 ? `turn-${range.start}` : `turn-${range.start}-seg-${segIdx}`;

        let segToolStepCount = 0;
        let segSumThinkingMs = 0;
        let segSumToolMs = 0;
        let segStartedAtMs: number | null = null;
        let segLatestEndMs: number | null = null;
        let segRunningToolHint: string | null = null;
        if (!hasQuestionInTurn) {
          segToolStepCount = toolStepCount;
          segStartedAtMs = startedAtMs;
          segRunningToolHint = runningToolHint;
        } else {
          for (const sIdx of segIndices) {
            const sit = classifiedItems[sIdx];
            if (sit.kind === "thinking") {
              if (typeof sit.started_at_ms === "number" && sit.started_at_ms > 0) {
                segStartedAtMs =
                  segStartedAtMs === null ? sit.started_at_ms : Math.min(segStartedAtMs, sit.started_at_ms);
                if (typeof sit.thinking_ms === "number" && sit.thinking_ms > 0) {
                  const endMs = sit.started_at_ms + sit.thinking_ms;
                  segLatestEndMs = segLatestEndMs === null ? endMs : Math.max(segLatestEndMs, endMs);
                }
              }
              if (typeof sit.thinking_ms === "number" && sit.thinking_ms > 0) {
                segSumThinkingMs += sit.thinking_ms;
              }
            } else if (sit.kind === "tool_group") {
              for (const round of sit.rounds) {
                const rec = round as unknown as {
                  calls?: unknown[];
                  started_at?: string | number | null;
                  started_at_ms?: number | null;
                };
                const rawRoundStart =
                  typeof rec.started_at_ms === "number" && Number.isFinite(rec.started_at_ms) && rec.started_at_ms > 0
                    ? rec.started_at_ms
                    : typeof rec.started_at === "string" && rec.started_at.trim()
                      ? Date.parse(rec.started_at)
                      : typeof rec.started_at === "number" && Number.isFinite(rec.started_at) && rec.started_at > 0
                        ? rec.started_at
                        : NaN;
                if (Number.isFinite(rawRoundStart) && rawRoundStart > 0) {
                  segStartedAtMs =
                    segStartedAtMs === null ? rawRoundStart : Math.min(segStartedAtMs, rawRoundStart);
                  if (typeof round.duration_ms === "number" && round.duration_ms > 0) {
                    const endMs = rawRoundStart + round.duration_ms;
                    segLatestEndMs = segLatestEndMs === null ? endMs : Math.max(segLatestEndMs, endMs);
                  }
                }
                segToolStepCount += Array.isArray(rec.calls) ? Math.max(1, rec.calls.length) : 1;
                if (typeof round.duration_ms === "number" && round.duration_ms > 0) {
                  segSumToolMs += round.duration_ms;
                }
                if (round.status === "running") {
                  segRunningToolHint = resolveAgentToolDisplayName(round.tool_id);
                }
              }
            } else if (sit.kind === "plan_card") {
              if (!segRunningToolHint) {
                const activePlanStep = sit.steps.find((st) => st.status === "running");
                if (activePlanStep) {
                  segRunningToolHint =
                    locale === "zh-CN"
                      ? activePlanStep.label_zh || resolveAgentToolDisplayName(activePlanStep.tool_id)
                      : resolveAgentToolDisplayName(activePlanStep.tool_id);
                }
              }
            }
          }
          // Only fall back to pre-question turn start when this segment precedes
          // the first question card; continuation segments after any question MUST
          // keep their own segment clock so pre-question wait/work time never leaks in.
          const segIsBeforeFirstQuestion = !hasQuestionInTurn || segFirstIdx < questionIndices[0];
          if (segStartedAtMs === null && isLastSegment && segIsAfterLastQuestion && segIsBeforeFirstQuestion) {
            segStartedAtMs = startedAtMs;
          }
        }

        const segIsContinuation = hasQuestionInTurn && segFirstIdx > questionIndices[0];
        const segIsInlineOnlyContinuation =
          segIsContinuation &&
          segToolStepCount === 0 &&
          segIndices.every((sIdx) => classifiedItems[sIdx].kind === "thinking");

        const segIsActive = hasQuestionInTurn
          ? segIsAfterLastQuestion && effectiveTurnActive
          : effectiveTurnActive;
        const segIsPaused = hasQuestionInTurn
          ? segIsAfterLastQuestion && isTurnParked
          : isTurnParked;
        const segIsCancelling = hasQuestionInTurn
          ? segIsAfterLastQuestion && isTurnCancelling
          : isTurnCancelling;
        const segClosedPauseOverlapMs =
          segStartedAtMs !== null
            ? computePausedOverlapMs(turnPauseIntervals, segStartedAtMs, segLatestEndMs)
            : 0;
        const segWallClockMs =
          segStartedAtMs !== null && segLatestEndMs !== null && segLatestEndMs > segStartedAtMs
            ? Math.max(0, segLatestEndMs - segStartedAtMs - segClosedPauseOverlapMs)
            : 0;
        const segDurationMs = !hasQuestionInTurn
          ? durationMs
          : segments.length === 1 && segIsAfterLastQuestion
            ? durationMs
            : segIsContinuation
              ? Math.max(segWallClockMs, segSumThinkingMs + segSumToolMs)
              : Math.max(segWallClockMs, segSumThinkingMs + segSumToolMs, segIsActive ? durationMs : 0);

        // 提问后若无新工具调用（仅有简短思考），不渲染独立的「已工作 X.X 秒」新计时条；
        // 直接把思考块以轻量单行「思考 · 持续了 X.X 秒」内联在回答后的卡片下方，保持同一轮连贯感。
        if (segIsInlineOnlyContinuation) {
          return;
        }

        const isExpanded =
          expandedTurns[segKey] !== undefined
            ? expandedTurns[segKey]
            : stepDetailMode === "detailed"
              ? true
              : (hasQuestionInTurn ? segIsAfterLastQuestion && isTurnActive : isTurnActive)
                ? true
                : collapseTiming === "next-input" && !hasSubsequentUserInput && isLastSegment
                  ? true
                  : false;
        const ownsActiveLiveDelta = Boolean(
          isTurnActive &&
            segIsAfterLastQuestion &&
            isLastSegment &&
            activeRunId !== null &&
            turnRunIds.has(activeRunId)
        );

        if (isTurnActive && segIsAfterLastQuestion && isLastSegment) {
          for (const rid of turnRunIds) {
            activeRunIdsWithHeader.add(rid);
            if (!isExpanded) {
              collapsedActiveRunIds.add(rid);
            }
          }
        }

        const segPausedAccumMs = !segIsAfterLastQuestion
          ? 0
          : segIsContinuation
            ? computePausedOverlapMs(turnPauseIntervals, segStartedAtMs, null)
            : pausedAccumMs;
        const segPauseStartedAtMs =
          segIsAfterLastQuestion && segIsPaused ? pauseStartedAtMs : null;
        const segFrozenAtMs =
          segIsAfterLastQuestion && segIsCancelling ? frozenAtMs : null;

        processGroupByFirstIdx.set(segFirstIdx, {
          turnKey: segKey,
          isActive: segIsActive,
          isPaused: segIsPaused,
          isCancelling: segIsCancelling,
          pausedAccumMs: segPausedAccumMs,
          pauseStartedAtMs: segPauseStartedAtMs,
          frozenAtMs: segFrozenAtMs,
          isExpanded,
          startedAtMs: segStartedAtMs,
          durationMs: segDurationMs,
          toolStepCount: segToolStepCount,
          runningToolHint: segIsActive ? segRunningToolHint : null,
          latestActionSummary: (() => {
            let latest: string | null = null;
            for (const sIdx of segIndices) {
              const sit = classifiedItems[sIdx];
              if (sit.kind === "tool_group") {
                for (const round of sit.rounds) {
                  const rec = round as unknown as { target_label?: unknown };
                  const target = typeof rec.target_label === "string" ? rec.target_label.trim() : "";
                  if (isFileReadOrInspectTool(round.tool_id) && target) {
                    const shortName = extractConciseFileLabel(target) ?? target;
                    latest = t("agent.toolSteps.readFileSummary", { name: shortName });
                  } else {
                    const display = resolveAgentToolDisplayName(round.tool_id);
                    latest = target ? `${display} · ${target}` : display;
                  }
                }
              } else if (sit.kind === "plan_card") {
                const activePlanStep = sit.steps.find((st) => st.status === "running") ?? sit.steps[sit.steps.length - 1];
                if (activePlanStep) {
                  latest =
                    (locale === "zh-CN" ? activePlanStep.label_zh : "") ||
                    resolveAgentToolDisplayName(activePlanStep.tool_id);
                }
              }
            }
            return latest;
          })(),
          itemIndices: [...segIndices],
          leadingInlineThinking: isLastSegment ? effectiveLeadingInlineThinking : null,
          trailingInlineThinking: isLastSegment ? effectiveTrailingInlineThinking : null,
          ownsActiveLiveDelta,
          hasLiveClassifiedThinking: segIndices.some((sIdx) => {
            const sit = classifiedItems[sIdx];
            return sit.kind === "thinking" && sit.status === "thinking";
          }),
          activeTurnRunId: ownsActiveLiveDelta ? activeRunId : null,
          isContinuation: segIsContinuation,
        });

        for (const cIdx of segIndices) {
          if (cIdx !== segFirstIdx) {
            nonFirstCollapsibleSet.add(cIdx);
          }
          byItemIdx.set(cIdx, {
            turnKey: segKey,
            isActive: segIsActive,
            isPaused: segIsPaused,
            isCancelling: segIsCancelling,
            pausedAccumMs: segPausedAccumMs,
            pauseStartedAtMs: segPauseStartedAtMs,
            frozenAtMs: segFrozenAtMs,
            isExpanded,
            isFirst: cIdx === segFirstIdx,
            startedAtMs: segStartedAtMs,
            durationMs: segDurationMs,
            toolStepCount: segToolStepCount,
            runningToolHint: segIsActive ? segRunningToolHint : null,
          });
        }
      });

      for (const rid of turnRunIds) {
        byRunId.set(rid, {
          isActive: effectiveTurnActive,
          isPaused: isTurnParked,
          isCancelling: isTurnCancelling,
          pausedAccumMs,
          pauseStartedAtMs,
          frozenAtMs,
          startedAtMs,
          durationMs,
        });
      }
    }

    return {
      byItemIdx,
      processGroupByFirstIdx,
      nonFirstCollapsibleSet,
      turnHasProcessBlockByItemIdx,
      byRunId,
      suppressedConclusionIndices,
      keepInlineThinkingIndices,
      suppressedDuplicateTerminalIndices,
      finalReplyIdxByItemIdx,
      renderItemIndices,
      activeRunIdsWithHeader,
      collapsedActiveRunIds,
    };
  }, [
    activeRunId,
    activeRunStartedAtMs,
    activeRunParkedForConfirm,
    activeRunParkedForQuestion,
    allConfirmPlanIds,
    allPlanCardIds,
    cancellingRunFrozenAt,
    classifiedItems,
    collapseTiming,
    expandedTurns,
    foldedReplies,
    forcedSubscene,
    locale,
    parkedClockByRun,
    runs,
    standaloneThinkingTextsByRunId,
    stepDetailMode,
    t,
    turnDurationMsByRun,
    wallClockTurnMsByRun,
  ]);

  // Single-owner task card arbitration using exact visibility + projected confirm state
  const taskCardLedger = useMemo(() => {
    const hiddenIndices = new Set<number>();
    for (const group of turnProcessMeta.processGroupByFirstIdx.values()) {
      if (!group.isExpanded) {
        for (const itemIdx of group.itemIndices) {
          hiddenIndices.add(itemIdx);
        }
      }
    }
    const knownTaskIds = new Set<string>();
    for (const tk of agentTasks) {
      const tid = typeof tk.task_id === "string" ? tk.task_id.trim() : "";
      if (tid) knownTaskIds.add(tid);
    }
    return buildSessionTaskCardLedger(classifiedItems, createdTaskIdsByPlan, {
      suppressedIndices: turnProcessMeta.suppressedDuplicateTerminalIndices,
      hiddenIndices,
      knownTaskIds,
    });
  }, [agentTasks, classifiedItems, createdTaskIdsByPlan, turnProcessMeta]);

  // liveDeltaMinHeight 与 ResizeObserver 已下沉至 ActiveEmbeddedLiveDeltaLeaf / ActiveStandaloneLiveDeltaLeaf 叶子组件

  // 统计本会话关联下载任务的进行中与已完成数量（供输入框上方统一眉栏展示）
  const sessionTaskProgress = useMemo(() => {
    const taskIdSet = new Set<string>(agentCreatedTaskIds(events));
    if (sessionWork) {
      for (const w of sessionWork) {
        for (const tid of w.created_task_ids) {
          taskIdSet.add(tid);
        }
      }
    }
    let activeTaskCount = 0;
    let completedTaskCount = 0;
    for (const task of agentTasks) {
      if (!taskIdSet.has(task.task_id)) continue;
      if (task.status === "completed") {
        completedTaskCount += 1;
      } else if (
        task.status === "running" ||
        task.status === "queued" ||
        task.status === "paused"
      ) {
        activeTaskCount += 1;
      }
    }
    return { activeTaskCount, completedTaskCount };
  }, [agentTasks, events, sessionWork]);

  // 滚动监听与跟随（带 150ms 程序滚动保护窗口，避免布局重排误中断自动跟随）
  const handleScrollWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    if (e.deltaY < 0) {
      programmaticScrollUntilRef.current = 0;
      userScrollIntentRef.current = true;
    }
  };

  const handleScrollTouchMove = () => {
    programmaticScrollUntilRef.current = 0;
    userScrollIntentRef.current = true;
  };

  const handleScroll = () => {
    const el = scrollContainerRef.current;
    if (!el) return;
    const distanceToBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const inProtectedWindow =
      Date.now() < programmaticScrollUntilRef.current && !userScrollIntentRef.current;
    if (inProtectedWindow) {
      setShowScrollBottomBtn(distanceToBottom > 120);
      return;
    }
    const nearBottom = distanceToBottom <= 40;
    if (nearBottom) {
      pinDisengagedRef.current = false;
      userScrollIntentRef.current = false;
      setShouldAutoScroll(true);
    } else if (userScrollIntentRef.current || distanceToBottom > 40) {
      pinDisengagedRef.current = true;
      setShouldAutoScroll(false);
    }
    setShowScrollBottomBtn(distanceToBottom > 120);
  };

  const scrollToBottom = (smooth = true) => {
    const el = scrollContainerRef.current;
    if (!el) return;
    pinDisengagedRef.current = false;
    userScrollIntentRef.current = false;
    programmaticScrollUntilRef.current = Date.now() + 150;
    el.scrollTo({
      top: el.scrollHeight,
      behavior: smooth ? "smooth" : "instant",
    });
    setShouldAutoScroll(true);
    setShowScrollBottomBtn(false);
  };

  useEffect(() => {
    pinDisengagedRef.current = false;
    userScrollIntentRef.current = false;
    programmaticScrollUntilRef.current = 0;
    setShouldAutoScroll(true);
    setShowScrollBottomBtn(false);
  }, [activeSessionId]);

  useEffect(() => {
    if (shouldAutoScroll && !pinDisengagedRef.current) {
      scrollToBottom(false);
    }
  }, [classifiedItems.length, shouldAutoScroll]);

  // Follow live streaming token growth while pinned to bottom without fighting user scroll-up
  useEffect(() => {
    if (!activeRunId) return;
    let rafId: number | null = null;
    const unsubscribe = liveDeltaStore.subscribe(() => {
      if (pinDisengagedRef.current || userScrollIntentRef.current) return;
      if (rafId !== null) return;
      const run = () => {
        rafId = null;
        if (pinDisengagedRef.current || userScrollIntentRef.current) return;
        const el = scrollContainerRef.current;
        if (!el) return;
        programmaticScrollUntilRef.current = Date.now() + 150;
        el.scrollTo({ top: el.scrollHeight, behavior: "instant" });
      };
      if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
        rafId = window.requestAnimationFrame(run);
      } else {
        run();
      }
    });
    return () => {
      unsubscribe();
      if (rafId !== null && typeof window !== "undefined" && typeof window.cancelAnimationFrame === "function") {
        window.cancelAnimationFrame(rafId);
      }
    };
  }, [activeRunId, liveDeltaStore]);

  const effectiveChannelReadiness = useMemo(
    () =>
      isAcpAdapterReadyToSend(selectedAcpAdapter)
        ? { ready: true, disabled: false, reason_zh: "" }
        : channelReadiness,
    [channelReadiness, selectedAcpAdapter]
  );

  const trackSwitchNotice = useMemo(
    () =>
      resolveTrackSwitchNotice({
        activeTrack: sessionTrackMeta,
        activeAdapterKey: sessionTrackAdapterKey,
        targetTrack: selectedAcpAdapter ? "acp_local" : "native_harness",
        targetAdapterKey: selectedAcpAdapter
          ? acpAdapterKey(selectedAcpAdapter.adapterId, selectedAcpAdapter.customId)
          : null,
        targetDisplayName: selectedAcpAdapter?.displayName ?? "EOStage",
        hasExistingMessages: events.length > 0,
      }),
    [events.length, selectedAcpAdapter, sessionTrackAdapterKey, sessionTrackMeta]
  );

  const activeReadOnlyBlockedReason =
    acpReadOnlyNotice && !trackSwitchNotice.requiresNewSession
      ? t("agent.acp.readOnlyComposerBlocked")
      : null;

  const attachAcpSessionListeners = useCallback(
    async (
      boundAcpSessId: string,
      boundUiSessId: string,
      expectedEpoch?: number
    ): Promise<boolean> => {
      const isBoundAcpSessionActive = () =>
        (expectedEpoch === undefined || acpLifecycleEpochRef.current === expectedEpoch) &&
        activeAcpSessionIdRef.current === boundAcpSessId &&
        activeSessionIdRef.current === boundUiSessId;

      const unsubs = await Promise.all([
        onAcpSessionUpdate(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            const normState = activeAcpNormStateRef.current;
            if (!normState) return;
            const mapped = normalizeAcpSessionUpdate(ev, normState);
            if (mapped.length === 0) return;
            setEvents((prev) => {
              const next = mergeAcpStreamEvents(prev, mapped, normState);
              eventsRef.current = next;
              return next;
            });
          },
          { sessionId: boundAcpSessId }
        ),
        onAcpPermissionRequest(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            const runId = activeAcpNormStateRef.current?.runId ?? `acp-run-${Date.now().toString(36)}`;
            const seq = activeAcpSeqRef.current++;
            const cardEvent = normalizeAcpPermissionRequestToConfirmCard(ev, runId, seq);
            setEvents((prev) => {
              const next = [...prev, cardEvent];
              eventsRef.current = next;
              return next;
            });
          },
          { sessionId: boundAcpSessId }
        ),
        onAcpModelsChanged(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            setAcpModels((prev) => ({
              currentModelId: ev.currentModelId ?? prev.currentModelId,
              availableModels:
                Array.isArray(ev.availableModels) && ev.availableModels.length > 0
                  ? ev.availableModels
                  : prev.availableModels,
              switching: false,
            }));
          },
          { sessionId: boundAcpSessId }
        ),
        onAcpQuestion(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            setAcpQuestions((prev) => {
              if (prev.some((q) => q.event.requestId === ev.requestId)) return prev;
              return [
                ...prev,
                {
                  event: ev,
                  status: ev.expectsResponse ? "pending" : "answered",
                  summaryText: ev.expectsResponse ? undefined : ev.prompt,
                  submitting: false,
                  errorMessage: null,
                },
              ];
            });
          },
          { sessionId: boundAcpSessId }
        ),
        onAcpAoiChanged(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            dispatchAcpAoiChanged(ev, {
              onOpenMap: () => openSplitPanel("map"),
              onUpdateAoi: (bounds, displayName, geometry) => {
                onUpdateWorkbenchAoi?.(
                  bounds,
                  displayName,
                  geometry ?? null,
                  activeSessionIdRef.current || null
                );
              },
              onSyncWorkingAoi: () => void onSyncWorkingAoi?.(),
              onFocusBounds: (bounds) => triggerFocusBounds(bounds),
            });
          },
          { sessionId: boundAcpSessId }
        ),
        onAcpSearchUpdated(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            dispatchAcpSearchUpdated(ev, {
              onOpenMap: () => openSplitPanel("map"),
              onSearchUpdated: (payload) => {
                if (onAgentSessionBatchSettled) {
                  void onAgentSessionBatchSettled({
                    sessionId: activeSessionIdRef.current || null,
                    batchId: payload.batch_id,
                    resourceId: null,
                    loadedCount: payload.total_items,
                    totalCount: payload.total_items,
                    selectThisBatch: true,
                  });
                } else if (onAgentSearchSettled) {
                  onAgentSearchSettled({ resourceId: null });
                }
              },
            });
          },
          { sessionId: boundAcpSessId }
        ),
        onAcpMapLayerLoad(
          (ev) => {
            if (!isBoundAcpSessionActive()) return;
            dispatchAcpMapLayerLoad(ev, {
              onOpenMap: () => openSplitPanel("map"),
              onFocusBounds: (bounds) => triggerFocusBounds(bounds),
              onMapLayerLoad: (payload) => {
                const targetWorkspace: MapWorkspaceId = `agent:${boundUiSessId}`;
                const layer = payload.layer;
                const rawBbox = layer.bbox;
                const validBbox: [number, number, number, number] | undefined =
                  Array.isArray(rawBbox) &&
                  rawBbox.length >= 4 &&
                  rawBbox.slice(0, 4).every((n) => typeof n === "number" && Number.isFinite(n))
                    ? [rawBbox[0], rawBbox[1], rawBbox[2], rawBbox[3]]
                    : undefined;
                const isVector = layer.layerKind === "vector";
                const handleFallbackOrError = (reason?: string) => {
                  setActionError(
                    reason?.trim() ||
                      t(
                        isVector
                          ? "errors.bridgeText.localGisReadFailed"
                          : "errors.bridgeText.localGisRasterPreviewMissing"
                      )
                  );
                };
                if (
                  layer.sourcePath &&
                  typeof getDesktopShellBridge().application.inspectLocalGisFile === "function"
                ) {
                  void inspectLocalGisFile(layer.sourcePath, { renderPreview: true })
                    .then((inspected) => {
                      if (!isBoundAcpSessionActive()) return;
                      const pushed = pushLocalGisResultToMapLayer(inspected, targetWorkspace);
                      if (pushed.ok) {
                        if (layer.title && layer.title.trim() && layer.title.trim() !== pushed.layer.title) {
                          unifiedMapLayerStore.updateLayerMeta(targetWorkspace, pushed.layer.id, {
                            title: layer.title.trim(),
                          });
                        }
                        if (typeof layer.opacity === "number" && Number.isFinite(layer.opacity)) {
                          unifiedMapLayerStore.setLayerOpacity(
                            targetWorkspace,
                            pushed.layer.id,
                            Math.max(0, Math.min(1, layer.opacity)),
                          );
                        }
                        if (layer.flyTo && !validBbox && pushed.layer.bbox) {
                          const [west, south, east, north] = pushed.layer.bbox;
                          triggerFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
                        }
                      } else {
                        handleFallbackOrError(pushed.error);
                      }
                    })
                    .catch((err) => {
                      if (!isBoundAcpSessionActive()) return;
                      handleFallbackOrError(
                        explainActionError(err, t("errors.bridgeText.localGisReadFailed"))
                      );
                    });
                } else {
                  handleFallbackOrError(t("errors.bridgeText.localGisBridgeUnavailable"));
                }
              },
            });
          },
          { sessionId: boundAcpSessId }
        ),
      ]);
      if (expectedEpoch !== undefined && acpLifecycleEpochRef.current !== expectedEpoch) {
        for (const unsub of unsubs) {
          try {
            unsub();
          } catch {
            /* ignore cleanup errors */
          }
        }
        return false;
      }
      activeAcpUnlistenersRef.current = unsubs;
      return true;
    },
    [
      onAgentSearchSettled,
      onAgentSessionBatchSettled,
      onSyncWorkingAoi,
      onUpdateWorkbenchAoi,
      openSplitPanel,
      t,
      triggerFocusBounds,
    ]
  );

  const handleAcpSetModel = useCallback(
    async (modelId: string) => {
      const sid = activeAcpSessionIdRef.current;
      if (!sid) return;
      setAcpModels((prev) => ({ ...prev, switching: true }));
      try {
        const res = await acpSessionSetModel({ sessionId: sid, modelId });
        if (activeAcpSessionIdRef.current !== sid) return;
        setAcpModels((prev) => ({
          currentModelId: res.currentModelId ?? modelId,
          availableModels:
            Array.isArray(res.availableModels) && res.availableModels.length > 0
              ? res.availableModels
              : prev.availableModels,
          switching: false,
        }));
      } catch (err) {
        if (activeAcpSessionIdRef.current !== sid) return;
        setAcpModels((prev) => ({ ...prev, switching: false }));
        emitTopToast({
          text: formatAcpShellError(err, t("agent.acp.subModelSwitchFailed")),
          tone: "danger",
        });
      }
    },
    [t]
  );

  const handleAcpRespondQuestion = useCallback(
    async (requestId: string, submission: AcpQuestionSubmission) => {
      const sid = activeAcpSessionIdRef.current;
      if (!sid) return;
      setAcpQuestions((prev) =>
        prev.map((q) =>
          q.event.requestId === requestId ? { ...q, submitting: true, errorMessage: null } : q
        )
      );
      try {
        await acpRespondQuestion({
          sessionId: sid,
          requestId,
          cancelled: submission.cancelled,
          ...(submission.selectedOptionIds.length > 0
            ? { selectedOptionIds: submission.selectedOptionIds }
            : {}),
          ...(submission.freeText !== undefined ? { freeText: submission.freeText } : {}),
          ...(submission.answers.length > 0 ? { answers: submission.answers } : {}),
        });
        if (activeAcpSessionIdRef.current !== sid) return;
        const summary = submission.cancelled
          ? t("agent.acp.questionCancelled")
          : submission.freeText ||
            (submission.selectedOptionIds.length > 0
              ? submission.selectedOptionIds.join(", ")
              : t("agent.acp.questionAnswered"));
        setAcpQuestions((prev) =>
          prev.map((q) =>
            q.event.requestId === requestId
              ? { ...q, status: submission.cancelled ? "cancelled" : "answered", summaryText: summary, submitting: false, errorMessage: null }
              : q
          )
        );
      } catch (err) {
        if (activeAcpSessionIdRef.current !== sid) return;
        const formatted = formatAcpShellError(err, t("agent.acp.questionRespondFailed"));
        const shouldCloseCard =
          submission.cancelled ||
          /not found|closed|inactive|expired|cancelled/i.test(formatted);
        setAcpQuestions((prev) =>
          prev.map((q) =>
            q.event.requestId === requestId
              ? shouldCloseCard
                ? {
                    ...q,
                    status: "cancelled",
                    summaryText: t("agent.acp.questionCancelled"),
                    submitting: false,
                    errorMessage: null,
                  }
                : { ...q, submitting: false, errorMessage: formatted }
              : q
          )
        );
      }
    },
    [t]
  );

  const resolveResumeAdapter = useCallback(
    (meta: { adapterId: AcpAdapterId; adapterLabel: string } | undefined): AcpPickerAdapterItem | null => {
      if (!meta) return null;
      const matchInList = (list: readonly AcpPickerAdapterItem[]): AcpPickerAdapterItem | null => {
        if (meta.adapterId === "custom") {
          return (
            list.find(
              (a) => a.adapterId === "custom" && a.displayName === meta.adapterLabel
            ) ?? null
          );
        }
        return list.find((a) => a.adapterId === meta.adapterId) ?? null;
      };
      const fromState = matchInList(acpAdapters);
      if (fromState) return fromState;
      const fallbackCfg = loadAcpSettingsConfig();
      const fromConfig = buildAcpPickerAdapters([], fallbackCfg);
      const configMatch = matchInList(fromConfig);
      if (configMatch) return configMatch;
      if (meta.adapterId !== "custom") {
        const entry = fallbackCfg.adapters[meta.adapterId];
        if (entry?.executableOverride?.trim() || entry?.argsOverride?.length) {
          return {
            channelId: `acp:${meta.adapterId}`,
            adapterId: meta.adapterId,
            displayName: meta.adapterLabel,
            status: "auth_required",
            ...(entry.executableOverride?.trim()
              ? {
                  resolvedExecutable: entry.executableOverride.trim(),
                  customExecutableOverride: entry.executableOverride.trim(),
                  executable: entry.executableOverride.trim(),
                }
              : {}),
            ...(entry.argsOverride?.length
              ? { customArgsOverride: entry.argsOverride, args: entry.argsOverride }
              : {}),
            enabled: entry.enabled !== false,
          };
        }
      }
      return null;
    },
    [acpAdapters]
  );
  resolveResumeAdapterRef.current = resolveResumeAdapter;

  const handleAcpResumeHistory = useCallback(
    async (historySessionId: string) => {
      if (isFixtureMode || !isRealDesktop) return;
      if (acpResumingRef.current) return;
      acpResumingRef.current = true;
      setAcpResumingHistoryId(historySessionId);
      setActionError(null);
      try {
        const targetMeta = acpHistoryItems.find((item) => item.id === historySessionId);
        const preMatchedAdapter = resolveResumeAdapter(targetMeta);
        const launchOverrides = preMatchedAdapter
          ? buildAcpSessionStartLaunchOverrides(preMatchedAdapter)
          : {};
        await closeActiveAcpSession();
        activeRunIdRef.current = null;
        setActiveRunId(null);
        liveDeltaStore.setImmediate(null);
        setRuns([]);
        const epoch = acpLifecycleEpochRef.current;
        const res = await acpSessionResume({
          historySessionId,
          permissionMode:
            displayedPermissionViewValue?.effective === "auto_approve"
              ? "auto_approve"
              : "confirm_changes",
          ...launchOverrides,
          injectBuiltinMcp: true,
        });
        if (acpLifecycleEpochRef.current !== epoch) {
          if (res.session?.sessionId) {
            void acpSessionClose({ sessionId: res.session.sessionId }).catch(() => {});
          }
          return;
        }
        const hydrated = hydrateAcpHistoryRecordToEvents(res.history);
        const matchedAdapter =
          preMatchedAdapter ?? resolveResumeAdapter(res.history.metadata);
        if (matchedAdapter) {
          setSelectedAcpAdapter(matchedAdapter);
        }
        setSessionTrackMeta("acp_local");
        setSessionTrackAdapterKey(
          matchedAdapter
            ? acpAdapterKey(matchedAdapter.adapterId, matchedAdapter.customId)
            : res.history.metadata.adapterId
        );
        eventsRef.current = hydrated.events;
        setEvents(hydrated.events);
        activeRunIdRef.current = null;
        setActiveRunId(null);
        liveDeltaStore.setImmediate(null);
        setRuns([]);
        activeAcpSeqRef.current = hydrated.nextSeq;

        if (res.mode === "resumed" && res.session) {
          const boundAcpSessId = res.session.sessionId;
          const boundUiSessId = `acp-ui-${boundAcpSessId}`;
          eventsSessionIdRef.current = boundUiSessId;
          activeAcpSessionIdRef.current = boundAcpSessId;
          activeSessionIdRef.current = boundUiSessId;
          setActiveSessionId(boundUiSessId);
          setAcpReadOnlyNotice(null);
          setAcpModels({
            currentModelId: res.session.currentModelId ?? res.history.metadata.modelId ?? null,
            availableModels: Array.isArray(res.session.availableModels)
              ? res.session.availableModels
              : [],
            switching: false,
          });
          saveSessionExecutionTrack(boundUiSessId, {
            execution_track: "acp_local",
            acp_adapter_id: res.history.metadata.adapterId,
            ...(matchedAdapter?.customId ? { acp_custom_id: matchedAdapter.customId } : {}),
            acp_display_name: res.history.metadata.adapterLabel,
          });
          const attached = await attachAcpSessionListeners(
            boundAcpSessId,
            boundUiSessId,
            epoch
          );
          if (!attached) {
            void acpSessionClose({ sessionId: boundAcpSessId }).catch(() => {});
            return;
          }
        } else {
          const readonlyUiId = `${ACP_UI_READONLY_SESSION_PREFIX}${historySessionId}`;
          const notice = {
            reason: res.reason,
            adapterId: res.history.metadata.adapterId,
            adapterLabel: res.history.metadata.adapterLabel,
          };
          rememberAcpReadOnlyNotice(readonlyUiId, notice);
          saveSessionExecutionTrack(readonlyUiId, {
            execution_track: "acp_local",
            acp_adapter_id: res.history.metadata.adapterId,
            ...(matchedAdapter?.customId ? { acp_custom_id: matchedAdapter.customId } : {}),
            acp_display_name: res.history.metadata.adapterLabel,
          });
          eventsSessionIdRef.current = readonlyUiId;
          activeAcpSessionIdRef.current = null;
          activeSessionIdRef.current = readonlyUiId;
          setActiveSessionId(readonlyUiId);
          setAcpModels({ currentModelId: null, availableModels: [], switching: false });
          setAcpReadOnlyNotice(notice);
        }
        void refreshAcpHistory();
      } catch (err) {
        emitTopToast({
          text: formatAcpShellError(err, t("agent.acp.historyResumeFailed")),
          tone: "danger",
        });
      } finally {
        acpResumingRef.current = false;
        setAcpResumingHistoryId(null);
      }
    },
    [
      acpHistoryItems,
      attachAcpSessionListeners,
      closeActiveAcpSession,
      displayedPermissionViewValue?.effective,
      isFixtureMode,
      isRealDesktop,
      liveDeltaStore,
      refreshAcpHistory,
      resolveResumeAdapter,
      t,
    ]
  );

  const handleAcpDeleteHistory = useCallback(
    async (historySessionId: string) => {
      if (isFixtureMode || !isRealDesktop) return;
      setAcpDeletingHistoryId(historySessionId);
      try {
        await acpHistoryDelete(historySessionId);
        const readonlyUiId = `${ACP_UI_READONLY_SESSION_PREFIX}${historySessionId}`;
        clearAcpReadOnlyNotice(readonlyUiId);
        setAcpHistoryItems((prev) => prev.filter((item) => item.id !== historySessionId));
        if (activeSessionIdRef.current === readonlyUiId) {
          setAcpReadOnlyNotice(null);
          activeSessionIdRef.current = "";
          eventsRef.current = [];
          eventsSessionIdRef.current = "";
          setActiveSessionId("");
          setEvents([]);
        }
      } catch (err) {
        emitTopToast({
          text: formatAcpShellError(err, t("agent.acp.historyDeleteFailed")),
          tone: "danger",
        });
      } finally {
        setAcpDeletingHistoryId(null);
      }
    },
    [isFixtureMode, isRealDesktop, t]
  );

  const handleAcpStartNewFromReadOnly = useCallback(() => {
    const notice = acpReadOnlyNotice;
    if (isAcpReadOnlyUiSessionId(activeSessionIdRef.current)) {
      clearAcpReadOnlyNotice(activeSessionIdRef.current);
    }
    void closeActiveAcpSession();
    activeSessionIdRef.current = "";
    setActiveSessionId("");
    setEvents([]);
    eventsRef.current = [];
    eventsSessionIdRef.current = "";
    if (notice) {
      const matched = acpAdapters.find((a) => a.adapterId === notice.adapterId) ?? null;
      if (matched) setSelectedAcpAdapter(matched);
    }
  }, [acpAdapters, acpReadOnlyNotice, closeActiveAcpSession]);

  const handleAcpAdapterSelect = useCallback(
    (adapter: AcpPickerAdapterItem | null) => {
      setSelectedAcpAdapter(adapter);
      if (!activeSessionId || events.length === 0) {
        if (adapter) {
          setSessionTrackMeta("acp_local");
          setSessionTrackAdapterKey(acpAdapterKey(adapter.adapterId, adapter.customId));
          saveSessionExecutionTrack(activeSessionId, {
            execution_track: "acp_local",
            acp_adapter_id: adapter.adapterId,
            ...(adapter.customId ? { acp_custom_id: adapter.customId } : {}),
            acp_display_name: adapter.displayName,
          });
        } else {
          setSessionTrackMeta("native_harness");
          setSessionTrackAdapterKey(null);
          saveSessionExecutionTrack(activeSessionId, { execution_track: "native_harness" });
        }
      }
    },
    [activeSessionId, events.length]
  );

  const renderTrackIsolationBanner = () => {
    if (!trackSwitchNotice.shouldShowNotice) return null;
    const message =
      trackSwitchNotice.direction === "to_native"
        ? t("agent.acp.switchNoticeToNative")
        : trackSwitchNotice.direction === "switch_acp"
          ? t("agent.acp.switchNoticeBetweenAcp", { name: trackSwitchNotice.targetName })
          : t("agent.acp.switchNoticeToAcp", { name: trackSwitchNotice.targetName });
    return (
      <div
        role="status"
        data-testid="acp-track-isolation-banner"
        className="flex items-center gap-2 rounded-[8px] border border-sp-line bg-sp-surface-muted px-3 py-1.5 text-xs text-sp-text-secondary"
      >
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-sp-status-warning" />
        <span className="min-w-0 flex-1 truncate">{message}</span>
      </div>
    );
  };

  // 发送指定文本（支持普通发送、附件发送、问题卡点选、排队出列、立即引导、编辑重发与重试轮次复用）
  const handleSendText = async (
    rawText: string,
    options?: {
      clearComposerOnSuccess?: boolean;
      clearAttachmentsOnSuccess?: boolean;
      clearWorkbenchHandoffSnapshotId?: string;
      restoreWorkbenchHandoffOnError?: WorkbenchHandoffSnapshot;
      workbenchHandoff?: WorkbenchHandoffSnapshot;
      restoreComposerOnError?: {
        text: string;
        attachments?: readonly ComposerAttachment[];
      };
      attachments?: readonly ComposerAttachment[];
      targetSessionOverride?: string | null;
      retryOnBusy?: boolean;
      modelSelectionOverride?: AgentModelSelection | null;
    }
  ) => {
    const trimmed = rawText.trim();
    const wireAttachments: WireAgentAttachment[] =
      options?.attachments && options.attachments.length > 0
        ? toWireAttachments(options.attachments)
        : [];
    if (
      (!trimmed && wireAttachments.length === 0) ||
      effectiveChannelReadiness.disabled ||
      activeReadOnlyBlockedReason
    ) return;
    if (
      activeRunId &&
      !activeRunParkedForConfirm &&
      !activeRunParkedForQuestion &&
      !options?.retryOnBusy
    ) {
      return;
    }

    // Track 3: Local ACP Agent execution path (strictly isolated from native Harness history)
    if (selectedAcpAdapter && !isFixtureMode) {
      if (!trimmed) return;
      if (!activeWorkspaceRootDir) {
        setActionError(t("agent.acp.workspaceRequired"));
        return;
      }
      setActionError(null);
      const nextAdapterKey = acpAdapterKey(selectedAcpAdapter.adapterId, selectedAcpAdapter.customId);
      const mustStartNew =
        !activeAcpSessionIdRef.current ||
        trackSwitchNotice.requiresNewSession ||
        sessionTrackMeta !== "acp_local" ||
        sessionTrackAdapterKey !== nextAdapterKey;

      let acpSessId = activeAcpSessionIdRef.current;
      let uiSessId = activeSessionId;
      let originContinuation: {
        originAcpSessionId: string;
        originUiSessionId: string;
        originRunId: string;
      } | null = null;
      try {
        if (mustStartNew) {
          await closeActiveAcpSession();
          const epoch = acpLifecycleEpochRef.current;
          const launchOverrides = buildAcpSessionStartLaunchOverrides(selectedAcpAdapter);
          const startResp = await acpSessionStart({
            adapterId: selectedAcpAdapter.adapterId,
            workspaceRoot: activeWorkspaceRootDir,
            ...(activeWorkspaceV2Id ? { workspaceId: activeWorkspaceV2Id } : {}),
            permissionMode:
              displayedPermissionViewValue?.effective === "auto_approve"
                ? "auto_approve"
                : "confirm_changes",
            ...launchOverrides,
            injectBuiltinMcp: true,
          });
          if (acpLifecycleEpochRef.current !== epoch) {
            void acpSessionClose({ sessionId: startResp.sessionId }).catch(() => {});
            return;
          }
          acpSessId = startResp.sessionId;
          activeAcpSessionIdRef.current = acpSessId;
          activeAcpSeqRef.current = 1;
          uiSessId = `acp-ui-${acpSessId}`;
          activeSessionIdRef.current = uiSessId;
          setActiveSessionId(uiSessId);
          setEvents([]);
          setAcpReadOnlyNotice(null);
          setAcpQuestions([]);
          setAcpModels({
            currentModelId: startResp.currentModelId ?? null,
            availableModels: Array.isArray(startResp.availableModels)
              ? startResp.availableModels
              : [],
            switching: false,
          });
          setSessionTrackMeta("acp_local");
          setSessionTrackAdapterKey(nextAdapterKey);
          saveSessionExecutionTrack(uiSessId, {
            execution_track: "acp_local",
            acp_adapter_id: selectedAcpAdapter.adapterId,
            ...(selectedAcpAdapter.customId ? { acp_custom_id: selectedAcpAdapter.customId } : {}),
            acp_display_name: selectedAcpAdapter.displayName,
          });

          const attached = await attachAcpSessionListeners(acpSessId, uiSessId, epoch);
          if (!attached) {
            void acpSessionClose({ sessionId: acpSessId }).catch(() => {});
            return;
          }
          void refreshAcpHistory();
        } else {
          setAcpQuestions((prev) => prev.filter((q) => q.status === "pending"));
        }

        if (!acpSessId) return;
        const runId = `acp-run-${Date.now().toString(36)}`;
        activeAcpNormStateRef.current = {
          runId,
          nextSeq: () => activeAcpSeqRef.current++,
          thoughtText: "",
          messageText: "",
          thoughtStepIndex: 0,
          startedAtMs: Date.now(),
          messageSegmentIndex: 0,
          activeMessageSegmentSeq: null,
          activeSegmentText: "",
          activeThoughtSeq: null,
        };
        const userSeq = activeAcpSeqRef.current++;
        setEvents((prev) => {
          const next = [
            ...prev,
            {
              seq: userSeq,
              kind: "message",
              payload: { run_id: runId, role: "user", text: trimmed, context: null },
            } as unknown as AgentStreamEvent,
          ];
          eventsRef.current = next;
          return next;
        });
        if (options?.clearComposerOnSuccess) setInputText("");
        const originUiSessionId = uiSessId || activeSessionIdRef.current || "";
        activeSessionIdRef.current = originUiSessionId;
        activeRunIdRef.current = runId;
        setActiveRunId(runId);
        originContinuation = {
          originAcpSessionId: acpSessId,
          originUiSessionId,
          originRunId: runId,
        };

        const promptRes = await acpSessionPrompt({ sessionId: acpSessId, text: trimmed });
        if (
          !isAcpPromptContinuationCurrent(
            originContinuation,
            {
              activeAcpSessionId: activeAcpSessionIdRef.current,
              activeUiSessionId: activeSessionIdRef.current,
              activeRunId: activeRunIdRef.current,
            },
            { requireMatchingRunId: true },
          )
        ) {
          return;
        }
        const fallbackSeq = activeAcpSeqRef.current++;
        setEvents((prev) => {
          const next = finalizeAcpTurnEvents(prev, {
            runId,
            stopReason: promptRes.stopReason,
            state: activeAcpNormStateRef.current,
            fallbackSeq,
          });
          eventsRef.current = next;
          return next;
        });
      } catch (err: unknown) {
        if (
          originContinuation &&
          !isAcpPromptContinuationCurrent(originContinuation, {
            activeAcpSessionId: activeAcpSessionIdRef.current,
            activeUiSessionId: activeSessionIdRef.current,
          })
        ) {
          return;
        }
        setActionError(formatAcpShellError(err, t("agent.workbench.sendFailed")));
      } finally {
        if (
          originContinuation &&
          isAcpPromptContinuationCurrent(
            originContinuation,
            {
              activeAcpSessionId: activeAcpSessionIdRef.current,
              activeUiSessionId: activeSessionIdRef.current,
              activeRunId: activeRunIdRef.current,
            },
            { requireMatchingRunId: true },
          )
        ) {
          cancelPendingAcpQuestions();
          activeRunIdRef.current = null;
          setActiveRunId(null);
        }
      }
      return;
    }

    // Switching back from ACP to native harness on an existing non-empty session
    // always starts a clean native session rather than splicing histories.
    if (
      trackSwitchNotice.requiresNewSession &&
      trackSwitchNotice.direction === "to_native" &&
      (activeAcpSessionIdRef.current || isSyntheticAcpUiSessionId(activeSessionId))
    ) {
      await closeActiveAcpSession();
      setSessionTrackMeta("native_harness");
      setSessionTrackAdapterKey(null);
      options = { ...options, targetSessionOverride: null };
    }

    const sessionTitleSeed =
      stripSkillPromptBlocks(trimmed).trim() ||
      wireAttachments[0]?.name ||
      t("agent.workbench.attachmentAnalysisSeed");

    if (isFixtureMode) {
      const demoSessId = activeSessionId || `demo-sess-${Date.now().toString(36)}`;
      if (!activeSessionId) {
        if (onSessionCreatedSnapshot) {
          await onSessionCreatedSnapshot(demoSessId);
        }
        const nowIso = new Date().toISOString();
        setSessions((prev) => [
          {
            session_id: demoSessId,
            title: sessionTitleFromRequest(sessionTitleSeed) ?? "新会话", // i18n-exempt: user-generated session title content
            created_at: nowIso,
            updated_at: nowIso,
            run_ids: ["demo-run-item"],
          },
          ...prev,
        ]);
        setActiveSessionId(demoSessId);
      }
      setEvents((prev) => [
        ...prev,
        {
          seq: prev.length + 1,
          kind: "message",
          payload: {
            role: "user",
            run_id: "demo-run-item",
            text: trimmed,
            context: wireAttachments.length > 0 ? { attachments: wireAttachments } : null,
          },
        },
      ]);
      clearRetainedPartialsForSession(demoSessId);
      if (options?.clearComposerOnSuccess) {
        setInputText("");
      }
      if (options?.clearAttachmentsOnSuccess) {
        setComposerAttachments([]);
        setAttachmentError(null);
      }
      if (options?.clearWorkbenchHandoffSnapshotId) {
        onDismissWorkbenchHandoff?.(options.clearWorkbenchHandoffSnapshotId);
      }
      setDemoNotice(t("agent.workbench.demoMessageSent"));
      return;
    }
    if (!bridge?.agent) return;
    const agent = bridge.agent;

    setActionError(null);
    setActionErrorNeedsSignIn(false);
    let targetSessionId = resolveNativeTargetSessionId(options, activeSessionId) ?? "";
    const sendToken = sessionGuard.capture();
    let createdHere = false;
    const isSendStillCurrent = () => {
      if (!sessionGuard.noNewChatSince(sendToken)) return false;
      if (createdHere) {
        return !activeSessionIdRef.current || activeSessionIdRef.current === targetSessionId;
      }
      return sessionGuard.stillCurrent(sendToken);
    };

    try {
      // 若当前没有活动会话，先创建一个并立即固化当前工作台 AOI/结果快照到该新会话
      if (!targetSessionId) {
        const created = await agent.sessionsCreate(sessionTitleFromRequest(sessionTitleSeed));
        if (!sessionGuard.stillCurrent(sendToken)) return;
        targetSessionId = created.session_id;
        createdHere = true;
        createdSessionPendingSendRef.current = created.session_id;
        lastProcessedWorkspaceSeqRef.current = 0;
        const draftSelection = resolveEffectiveModelSelection(
          enabledModelChannels,
          readSessionModelSelection(null) ?? modelSelectionRef.current,
          { preferVision: hasImageAttachments || wireAttachments.some((attachment) => attachment.kind === "image") }
        );
        saveSessionModelSelection(created.session_id, draftSelection);
        modelSelectionRef.current = draftSelection;
        if (onSessionCreatedSnapshot) {
          await onSessionCreatedSnapshot(created.session_id);
          if (!isSendStillCurrent()) return;
        }
        sessionDraftsRef.current["__new__"] = "";
        saveStoredSessionDraft("__new__", "");
        if (options?.clearComposerOnSuccess) {
          sessionDraftsRef.current[created.session_id] = "";
          saveStoredSessionDraft(created.session_id, "");
          setInputTextState("");
        }
        setActiveSessionId(created.session_id);
        await refreshSessions(created.session_id);
        if (!isSendStillCurrent()) return;
      }

      // Queued/steering turns are bound to the handoff captured when they were
      // queued, not to whichever batch happens to be active when they fire.
      if (options?.workbenchHandoff?.importedBatchId) {
        if (!onActivateWorkbenchHandoff) {
          throw new Error("AGENT_HANDOFF_ACTIVATION_UNAVAILABLE");
        }
        await onActivateWorkbenchHandoff(options.workbenchHandoff);
        if (!isSendStillCurrent()) return;
      }

      // 只要 pendingSessionMode 非 null 且有目标会话，发送前都先应用；成功才清空；失败不发送并保留输入
      if (pendingSessionMode && targetSessionId) {
        const applied = await applyPendingSessionMode(
          (sid, mode) => agent.permissionModeSetSession(sid, mode),
          targetSessionId,
          pendingSessionMode
        );
        if (!isSendStillCurrent()) return;
        if (!applied.ok) {
          setActionError(t("agent.permission.applyFailed"));
          return;
        }
        setPendingSessionMode(null);
        if (applied.view) {
          permissionReqSeqRef.current++;
          setPermissionView(applied.view);
        }
      }

      // 构造 SendContext：优先保留真实 Polygon / MultiPolygon 矢量边界；
      // 当工作区高精度多边形序列化超过 200 KiB（如成都市 276 KiB、合肥市 784 KiB 等精细行政边界）时，
      // 传递轻量引用 { ref: "working_aoi" }，由后端直接从 Store 的 working_aoi 水合完整真实多边形，
      // 既严格保留真实多边形几何（CAPB-AOI-001），又避免触发 SendContext 256 KiB IPC 上限与事件流膨胀。
      const effectiveAoiLabel = aoiLabel && aoiLabel !== "全球视图" ? aoiLabel : "工作区范围"; // i18n-exempt: model-facing send-context content and existing label identity
      const INLINE_WORKING_AOI_MAX_BYTES = 200 * 1024;
      const workingGeometryOversized =
        workingGeometry &&
        typeof workingGeometry === "object" &&
        new TextEncoder().encode(JSON.stringify(workingGeometry)).length >
          INLINE_WORKING_AOI_MAX_BYTES;
      const resolvedGeometry: Record<string, unknown> | null =
        workingGeometry && typeof workingGeometry === "object"
          ? workingGeometryOversized
            ? { ref: "working_aoi" }
            : workingGeometry
          : workbenchAoi
            ? {
                type: "Polygon",
                coordinates: [
                  [
                    [workbenchAoi.west, workbenchAoi.south],
                    [workbenchAoi.east, workbenchAoi.south],
                    [workbenchAoi.east, workbenchAoi.north],
                    [workbenchAoi.west, workbenchAoi.north],
                    [workbenchAoi.west, workbenchAoi.south],
                  ],
                ],
              }
            : null;
      const activeSessionKey = targetSessionId || "__global__";
      const rememberedSelection = readSessionModelSelection(targetSessionId);
      const activeModelSelection =
        options && "modelSelectionOverride" in options && options.modelSelectionOverride !== undefined
          ? options.modelSelectionOverride
          : rememberedSelection ?? modelSelectionRef.current;
      const selectionHealth = resolveSelectionHealth(enabledModelChannels, activeModelSelection, {
        preferVision: hasImageAttachments || wireAttachments.some((attachment) => attachment.kind === "image"),
      });
      if (selectionHealth.status === "stale") {
        // Never send with a remembered model that is no longer available;
        // ask the user to switch models first.
        setActionError(t("agent.modelStaleRecoveryBlocked"));
        return;
      }
      const baseSendContext = buildSendContext(
        resolvedGeometry
          ? {
              label: effectiveAoiLabel,
              geometry: resolvedGeometry,
            }
          : null,
        null,
        null,
        selectionHealth.selection ?? null,
      );
      const sendContext =
        wireAttachments.length > 0
          ? ({ ...baseSendContext, attachments: wireAttachments } as typeof baseSendContext)
          : baseSendContext;

      // 底层对应 agent_send（若刚从 runCancel 转向，宿主后台线程释放 live 锁可能有短暂毫秒窗口，按需自动重试）
      let runId: string | null = null;
      const maxAttempts = options?.retryOnBusy ? 25 : 1;
      for (let attempt = 0; attempt < maxAttempts; attempt++) {
        if (!isSendStillCurrent()) return;
        try {
          runId = await bridge.agent.send(targetSessionId, trimmed, sendContext);
          break;
        } catch (sendErr: any) {
          const errStr = JSON.stringify(sendErr || "").toLowerCase();
          const isTransientBusy =
            attempt + 1 < maxAttempts &&
            (errStr.includes("busy") || errStr.includes("running"));
          if (!isTransientBusy) {
            throw sendErr;
          }
          await new Promise((r) => setTimeout(r, 150));
        }
      }
      if (!runId || !isSendStillCurrent()) return;

      if (options?.attachments && options.attachments.length > 0) {
        options.attachments.forEach((att, attIdx) => {
          if (att.kind !== "image") return;
          const rawUrl = att.previewUrl || att.dataBase64;
          if (!rawUrl) return;
          const normalized = rawUrl.startsWith("data:")
            ? rawUrl
            : `data:${att.mimeType || "image/png"};base64,${rawUrl}`;
          sentImageFallbackByRunRef.current.set(`${runId}:${attIdx}`, normalized);
        });
      }

      if (options?.clearComposerOnSuccess) {
        setInputText("");
      }
      if (options?.clearAttachmentsOnSuccess) {
        setComposerAttachments([]);
        setAttachmentError(null);
      }
      if (options?.clearWorkbenchHandoffSnapshotId) {
        onDismissWorkbenchHandoff?.(options.clearWorkbenchHandoffSnapshotId);
      }
      clearRetainedPartialsForSession(targetSessionId);
      liveDeltaStore.setImmediate(null);
      ensureCachedRunStartedAt(runId, Date.now());
      setActiveRunId(runId);

      // 立即触发一次拉取
      if (lastFencedSessionIdRef.current !== targetSessionId) {
        lastFencedSessionIdRef.current = targetSessionId;
        threadLedger.recordSessionEntry(targetSessionId);
      }
      const sendPollStamp = threadLedger.nextMonotonicStamp();
      const page = await agent.streamPoll(targetSessionId, cursorRef.current);
      if (!isSendStillCurrent()) return;
      if (page.events.length > 0) {
        cursorRef.current = page.cursor;
        const pageMeta = (page as { ledger_meta?: SessionLedgerMeta | null }).ledger_meta ?? null;
        const sendFence = threadLedger.getSessionEntryFence(targetSessionId);
        setEvents((prev) => {
          const reconciled = reconcileStreamEventsWithLedger(
            threadLedger,
            targetSessionId,
            prev,
            page.events,
            {
              requestedAt: sendPollStamp,
              entryFenceMs: sendFence,
              mode: "incremental",
              ledgerMeta: pageMeta,
            }
          );
          if (reconciled.blocked) return prev;
          eventsSessionIdRef.current = targetSessionId;
          eventsRef.current = reconciled.events as AgentStreamEvent[];
          return reconciled.events as AgentStreamEvent[];
        });
      }

      const updatedRuns = await agent.runsList(targetSessionId);
      if (!isSendStillCurrent()) return;
      setRuns(updatedRuns);
      const justSentRun = updatedRuns.find((r) => r.run_id === runId);
      if (justSentRun && justSentRun.status !== "running") {
        setActiveRunId(null);
      }
    } catch (err: any) {
      if (!isSendStillCurrent()) return;
      if (options?.restoreWorkbenchHandoffOnError) {
        onRestoreWorkbenchHandoff?.(options.restoreWorkbenchHandoffOnError);
      }
      if (options?.restoreComposerOnError) {
        const { text: failedText, attachments: failedAttachments } = options.restoreComposerOnError;
        if (failedText) {
          setInputText((cur) => (cur.trim().length === 0 ? failedText : cur));
        }
        const handoffAttId = options.restoreWorkbenchHandoffOnError
          ? `att-handoff-${options.restoreWorkbenchHandoffOnError.id}`
          : null;
        const userAttachments = (failedAttachments ?? []).filter((a) => a.id !== handoffAttId);
        if (userAttachments.length > 0) {
          setComposerAttachments((cur) => (cur.length === 0 ? [...userAttachments] : cur));
        }
      }
      const code = typeof err?.code === "string" ? err.code : "";
      setActionErrorNeedsSignIn(
        code === "login_required_for_paid_model" || code === "guest_rate_limited"
      );
      setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
    } finally {
      if (createdHere && createdSessionPendingSendRef.current === targetSessionId) {
        createdSessionPendingSendRef.current = null;
      }
    }
  };

  // 发送输入框消息：空闲时直接发送（支持纯文本、图片/文件或显式工作台引用）；回复进行中按「通用设置」走排队等待或立即引导
  const handleSendMessage = async () => {
    const trimmed = inputText.trim();
    const pendingAttachments = composerAttachmentsRef.current;
    const pendingHandoff = pendingWorkbenchHandoffRef.current;
    if (pendingAttachments.length > MAX_COMPOSER_ATTACHMENTS) {
      setAttachmentError(t("agent.composer.maxAttachmentsError", { max: MAX_COMPOSER_ATTACHMENTS }));
      return;
    }
    const effectiveSendAttachments = pendingAttachments;
    const sentHandoffSnapshotId = pendingHandoff?.id;
    if ((!trimmed && effectiveSendAttachments.length === 0) || channelReadiness.disabled) return;

    if ((!activeRunId || activeRunParkedForConfirm || activeRunParkedForQuestion) && !isSteering) {
      await handleSendText(trimmed, {
        clearComposerOnSuccess: true,
        clearAttachmentsOnSuccess: true,
        clearWorkbenchHandoffSnapshotId: sentHandoffSnapshotId,
        workbenchHandoff: pendingHandoff?.importedBatchId ? pendingHandoff : undefined,
        attachments: effectiveSendAttachments,
      });
      return;
    }

    if (busySendMode === "steer") {
      pendingSteerPayloadRef.current = {
        text: trimmed,
        ...(effectiveSendAttachments.length > 0 ? { attachments: effectiveSendAttachments } : {}),
        ...(pendingHandoff ? { workbenchHandoff: pendingHandoff } : {}),
      };
      setInputText("");
      setComposerAttachments([]);
      setAttachmentError(null);
      if (sentHandoffSnapshotId) onDismissWorkbenchHandoff?.(sentHandoffSnapshotId);
      setIsSteering(true);
      if (activeAcpSessionIdRef.current) {
        cancelPendingAcpQuestions();
        try {
          await acpSessionCancel({ sessionId: activeAcpSessionIdRef.current });
        } catch {
          // 若当前轮恰好已完成，下方空转监听会自动承接发送
        }
      } else if (activeRunId && bridge?.agent && !isFixtureMode) {
        if (activeSessionIdRef.current) {
          threadLedger.bumpAbortGeneration(activeSessionIdRef.current);
          capturePartialStreamOnTerminal(
            activeSessionIdRef.current,
            activeRunId,
            eventsSessionIdRef.current === activeSessionIdRef.current ? eventsRef.current : [],
            "cancelled"
          );
        }
        try {
          await bridge.agent.runCancel(activeRunId);
        } catch {
          // 若当前轮恰好已完成，下方空转监听会自动承接发送
        }
      }
      return;
    }

    // 默认：加入待发队列，输入框立即清空以便继续输入或一键点击「立即引导」
    setQueuedMessages((prev) => [
      ...prev,
      {
        id: `q-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
        text: trimmed,
        ...(effectiveSendAttachments.length > 0
          ? { attachments: effectiveSendAttachments, attachmentCount: effectiveSendAttachments.length }
          : {}),
        ...(pendingHandoff ? { workbenchHandoff: pendingHandoff } : {}),
      },
    ]);
    setInputText("");
    setComposerAttachments([]);
    setAttachmentError(null);
    if (sentHandoffSnapshotId) onDismissWorkbenchHandoff?.(sentHandoffSnapshotId);
  };

  // 在待发队列中对某条消息点「立即引导」：中止当前生成并优先按该新消息转向
  const handleSteerQueued = useCallback(
    async (id: string) => {
      const target = queuedMessages.find((m) => m.id === id);
      if (!target) return;
      setQueuedMessages((prev) => prev.filter((m) => m.id !== id));
      pendingSteerPayloadRef.current = {
        text: target.text,
        ...(target.attachments?.length ? { attachments: target.attachments } : {}),
        ...(target.workbenchHandoff ? { workbenchHandoff: target.workbenchHandoff } : {}),
      };
      setIsSteering(true);
      if (activeAcpSessionIdRef.current) {
        cancelPendingAcpQuestions();
        try {
          await acpSessionCancel({ sessionId: activeAcpSessionIdRef.current });
        } catch {
          // ignore if run just finished
        }
      } else if (activeRunId && bridge?.agent && !isFixtureMode) {
        if (activeSessionIdRef.current) {
          threadLedger.bumpAbortGeneration(activeSessionIdRef.current);
          capturePartialStreamOnTerminal(
            activeSessionIdRef.current,
            activeRunId,
            eventsSessionIdRef.current === activeSessionIdRef.current ? eventsRef.current : [],
            "cancelled"
          );
        }
        try {
          await bridge.agent.runCancel(activeRunId);
        } catch {
          // ignore if run just finished
        }
      } else if (!activeRunId) {
        const nextSteer = pendingSteerPayloadRef.current;
        pendingSteerPayloadRef.current = null;
        setIsSteering(false);
        if (nextSteer) {
          void handleSendText(nextSteer.text, {
            retryOnBusy: true,
            attachments: nextSteer.attachments,
            restoreWorkbenchHandoffOnError: nextSteer.workbenchHandoff,
            workbenchHandoff: nextSteer.workbenchHandoff,
            restoreComposerOnError: {
              text: nextSteer.text,
              attachments: nextSteer.attachments,
            },
          });
        }
      }
    },
    [activeRunId, bridge?.agent, isFixtureMode, queuedMessages]
  );

  const handleEditQueued = useCallback((id: string) => {
    setQueuedMessages((prev) => {
      const target = prev.find((m) => m.id === id);
      if (target) {
        setInputText((cur) => (cur.trim().length > 0 ? `${cur}\n${target.text}` : target.text));
        if (target.workbenchHandoff) {
          onRestoreWorkbenchHandoff?.(target.workbenchHandoff);
        }
        const handoffAttId = target.workbenchHandoff
          ? `att-handoff-${target.workbenchHandoff.id}`
          : null;
        const userAtts = (target.attachments ?? []).filter((a) => a.id !== handoffAttId);
        if (userAtts.length > 0) {
          setComposerAttachments((cur) => [
            ...cur,
            ...userAtts.slice(0, MAX_COMPOSER_ATTACHMENTS - cur.length),
          ]);
        }
      }
      return prev.filter((m) => m.id !== id);
    });
  }, [onRestoreWorkbenchHandoff]);

  const handleRemoveQueued = useCallback((id: string) => {
    setQueuedMessages((prev) => prev.filter((m) => m.id !== id));
  }, []);

  // 当上一轮结束或被转向取消后（activeRunId 清空），自动派发挂起的「立即引导」或队首待发消息
  useEffect(() => {
    if (activeRunId || channelReadiness.disabled) return;
    if (pendingSteerPayloadRef.current) {
      const steerPayload = pendingSteerPayloadRef.current;
      pendingSteerPayloadRef.current = null;
      setIsSteering(false);
      void handleSendText(steerPayload.text, {
        retryOnBusy: true,
        attachments: steerPayload.attachments,
        restoreWorkbenchHandoffOnError: steerPayload.workbenchHandoff,
        workbenchHandoff: steerPayload.workbenchHandoff,
        restoreComposerOnError: {
          text: steerPayload.text,
          attachments: steerPayload.attachments,
        },
      });
      return;
    }
    if (queuedMessages.length > 0) {
      const [first, ...rest] = queuedMessages;
      setQueuedMessages(rest);
      void handleSendText(first.text, {
        retryOnBusy: true,
        attachments: first.attachments,
        restoreWorkbenchHandoffOnError: first.workbenchHandoff,
        workbenchHandoff: first.workbenchHandoff,
        restoreComposerOnError: {
          text: first.text,
          attachments: first.attachments,
        },
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeRunId, channelReadiness.disabled, queuedMessages]);

  // 重试轮次：截断该用户消息起的所有后续事件并恢复轮前工作区与 AOI，再发送文本及附带图片/文件
  const handleEditResendTurn = async (
    beforeSeq: number,
    newText: string,
    originalAttachments: readonly WireAgentAttachment[] = []
  ) => {
    const trimmed = newText.trim();
    if ((!trimmed && originalAttachments.length === 0) || activeRunId) return;
    const keptEvents = events.filter((e) => e.seq < beforeSeq);
    const keptBatchIds = extractSessionBatchesFromEvents(keptEvents).map((b) => b.batchId);
    streamEpochRef.current += 1;
    if (isFixtureMode) {
      const fixtureSid = activeSessionId || "demo-session";
      clearRetainedPartialsForSession(fixtureSid);
      setEvents(keptEvents);
      threadLedger.truncateSessionEventsFrom(fixtureSid, eventsRef.current, beforeSeq);
      authoritativeResetSessionRef.current = fixtureSid;
      eventsSessionIdRef.current = fixtureSid;
      eventsRef.current = keptEvents;
      autoHydratedHistoryBatchesRef.current.clear();
      const keptSet = new Set(keptBatchIds);
      setLocalHydratedBatches((prev) => prev.filter((b) => keptSet.has(b.batchId)));
      setHydratedBatchScenes([]);
      setHydratedBatchTotalCount(null);
      setLocalBatchFilter("all");
      unifiedMapLayerStore.truncateWorkspaceFromSeq(agentMapWorkspaceId, beforeSeq);
      await handleSendText(trimmed, {
        attachments: fromWireAttachments(originalAttachments),
      });
      return;
    }
    if (isSyntheticAcpUiSessionId(activeSessionId) && activeSessionId) {
      if (acpReadOnlyNotice !== null) {
        setActionError(t("agent.acp.readOnlyComposerBlocked"));
        return;
      }
      if (resolveAcpRewindPolicy(keptEvents.length) === "refuse_mid_thread") {
        setActionError(t("agent.acp.rewindUnsupported"));
        return;
      }
      if (activeAcpSessionIdRef.current) {
        if (activeRunId) {
          try {
            await acpSessionCancel({ sessionId: activeAcpSessionIdRef.current });
          } catch {
            // ignore if ACP session already idle
          }
        }
        await closeActiveAcpSession();
      }
      clearRetainedPartialsForSession(activeSessionId);
      setEvents(keptEvents);
      threadLedger.truncateSessionEventsFrom(activeSessionId, eventsRef.current, beforeSeq);
      authoritativeResetSessionRef.current = activeSessionId;
      eventsSessionIdRef.current = activeSessionId;
      eventsRef.current = keptEvents;
      autoHydratedHistoryBatchesRef.current.clear();
      const keptSet = new Set(keptBatchIds);
      setLocalHydratedBatches((prev) => prev.filter((b) => keptSet.has(b.batchId)));
      setHydratedBatchScenes([]);
      setHydratedBatchTotalCount(null);
      setLocalBatchFilter("all");
      unifiedMapLayerStore.truncateWorkspaceFromSeq(`agent:${activeSessionId}`, beforeSeq);
      await onAgentSessionTruncated?.({
        sessionId: activeSessionId,
        beforeSeq,
        keptBatchIds,
        restoreWorkspace: true,
        aoiRestored: false,
        workspaceRestored: true,
        cancelledTaskIds: [],
      });
      await handleSendText(trimmed, {
        targetSessionOverride: activeSessionId,
        attachments: fromWireAttachments(originalAttachments),
      });
      return;
    }
    if (!activeSessionId || !bridge?.agent) return;
    const turnToken = sessionGuard.capture();
    try {
      setActionError(null);
      const res = bridge.agent.sessionTruncate
        ? await bridge.agent.sessionTruncate(activeSessionId, beforeSeq, true)
        : null;
      if (!sessionGuard.stillCurrent(turnToken)) return;
      if (res) {
        cursorRef.current = res.cursor;
        lastProcessedWorkspaceSeqRef.current = Math.min(
          lastProcessedWorkspaceSeqRef.current,
          Math.max(0, beforeSeq - 1)
        );
        if (res.aoi_restored) {
          void onSyncWorkingAoi?.();
        }
      }
      clearRetainedPartialsForSession(turnToken.sessionId!);
      setEvents(keptEvents);
      threadLedger.truncateSessionEventsFrom(turnToken.sessionId!, eventsRef.current, beforeSeq);
      authoritativeResetSessionRef.current = turnToken.sessionId!;
      eventsSessionIdRef.current = turnToken.sessionId!;
      eventsRef.current = keptEvents;
      autoHydratedHistoryBatchesRef.current.clear();
      const keptSet = new Set(keptBatchIds);
      setLocalHydratedBatches((prev) => prev.filter((b) => keptSet.has(b.batchId)));
      setHydratedBatchScenes([]);
      setHydratedBatchTotalCount(null);
      setLocalBatchFilter("all");
      unifiedMapLayerStore.truncateWorkspaceFromSeq(`agent:${turnToken.sessionId!}`, beforeSeq);
      await onAgentSessionTruncated?.({
        sessionId: turnToken.sessionId!,
        beforeSeq,
        keptBatchIds,
        restoreWorkspace: true,
        aoiRestored: Boolean(res?.aoi_restored),
        workspaceRestored: Boolean(res?.workspace_restored),
        cancelledTaskIds: res?.cancelled_task_ids ?? [],
      });
      if (!sessionGuard.stillCurrent(turnToken)) return;
      const wireAttachmentsToResend =
        res?.reverted_attachments && res.reverted_attachments.length > 0
          ? res.reverted_attachments
          : originalAttachments;
      await handleSendText(trimmed, {
        targetSessionOverride: turnToken.sessionId,
        attachments: fromWireAttachments(wireAttachmentsToResend),
      });
    } catch (err: any) {
      if (!sessionGuard.stillCurrent(turnToken)) return;
      setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
    }
  };

  // 确认「撤回并编辑」：允许运行中或空闲时截断，可选回退工作区与取消本轮未完成下载，并完整回填文本与附件至输入框
  const handleConfirmRevertAndEdit = async (
    beforeSeq: number,
    originalText: string,
    restoreWorkspace: boolean,
    originalAttachments: readonly WireAgentAttachment[] = []
  ) => {
    if (!activeSessionId && !isFixtureMode) return;
    const prevActiveRunId = activeRunId;
    streamEpochRef.current += 1;
    setActiveRunId(null);
    liveDeltaStore.setImmediate(null);
    setQueuedMessages([]);
    pendingSteerPayloadRef.current = null;
    setIsSteering(false);
    setSubmittingQuestionId(null);

    const keptEvents = events.filter((e) => e.seq < beforeSeq);
    const keptBatchIds = extractSessionBatchesFromEvents(keptEvents).map((b) => b.batchId);

    if (isFixtureMode) {
      const fixtureSid = activeSessionId || "demo-session";
      clearRetainedPartialsForSession(fixtureSid);
      setEvents(keptEvents);
      threadLedger.truncateSessionEventsFrom(fixtureSid, eventsRef.current, beforeSeq);
      authoritativeResetSessionRef.current = fixtureSid;
      eventsSessionIdRef.current = fixtureSid;
      eventsRef.current = keptEvents;
      autoHydratedHistoryBatchesRef.current.clear();
      if (restoreWorkspace) {
        const keptSet = new Set(keptBatchIds);
        setLocalHydratedBatches((prev) => prev.filter((b) => keptSet.has(b.batchId)));
        setHydratedBatchScenes([]);
        setHydratedBatchTotalCount(null);
        setLocalBatchFilter("all");
        unifiedMapLayerStore.truncateWorkspaceFromSeq(agentMapWorkspaceId, beforeSeq);
      }
      await onAgentSessionTruncated?.({
        sessionId: activeSessionId || "demo-session",
        beforeSeq,
        keptBatchIds,
        restoreWorkspace,
        aoiRestored: restoreWorkspace,
        workspaceRestored: restoreWorkspace,
        cancelledTaskIds: [],
      });
      setInputText(originalText);
      const restored = fromWireAttachments(originalAttachments);
      setComposerAttachments(restored);
      setAttachmentError(null);
      setComposerFocusNonce((n) => n + 1);
      return;
    }
    if (isSyntheticAcpUiSessionId(activeSessionId) && activeSessionId) {
      if (acpReadOnlyNotice !== null) {
        setActionError(t("agent.acp.readOnlyComposerBlocked"));
        return;
      }
      if (resolveAcpRewindPolicy(keptEvents.length) === "refuse_mid_thread") {
        setActionError(t("agent.acp.rewindUnsupported"));
        return;
      }
      if (activeAcpSessionIdRef.current) {
        if (prevActiveRunId) {
          try {
            await acpSessionCancel({ sessionId: activeAcpSessionIdRef.current });
          } catch {
            // ignore if ACP session already idle
          }
        }
        await closeActiveAcpSession();
      }
      clearRetainedPartialsForSession(activeSessionId);
      setEvents(keptEvents);
      threadLedger.truncateSessionEventsFrom(activeSessionId, eventsRef.current, beforeSeq);
      authoritativeResetSessionRef.current = activeSessionId;
      eventsSessionIdRef.current = activeSessionId;
      eventsRef.current = keptEvents;
      autoHydratedHistoryBatchesRef.current.clear();
      if (restoreWorkspace) {
        const keptSet = new Set(keptBatchIds);
        setLocalHydratedBatches((prev) => prev.filter((b) => keptSet.has(b.batchId)));
        setHydratedBatchScenes([]);
        setHydratedBatchTotalCount(null);
        setLocalBatchFilter("all");
        unifiedMapLayerStore.truncateWorkspaceFromSeq(`agent:${activeSessionId}`, beforeSeq);
      }
      await onAgentSessionTruncated?.({
        sessionId: activeSessionId,
        beforeSeq,
        keptBatchIds,
        restoreWorkspace,
        aoiRestored: false,
        workspaceRestored: restoreWorkspace,
        cancelledTaskIds: [],
      });
      setInputText(originalText);
      const restored = fromWireAttachments(originalAttachments);
      setComposerAttachments(restored);
      setAttachmentError(null);
      setComposerFocusNonce((n) => n + 1);
      return;
    }

    if (!activeSessionId || !bridge?.agent) return;
    const turnToken = sessionGuard.capture();
    try {
      setActionError(null);
      const res = bridge.agent.sessionTruncate
        ? await bridge.agent.sessionTruncate(activeSessionId, beforeSeq, restoreWorkspace)
        : null;
      if (!sessionGuard.stillCurrent(turnToken)) return;
      if (res) {
        cursorRef.current = res.cursor;
      }
      lastProcessedWorkspaceSeqRef.current = Math.min(
        lastProcessedWorkspaceSeqRef.current,
        Math.max(0, beforeSeq - 1)
      );
      clearRetainedPartialsForSession(turnToken.sessionId!);
      setEvents(keptEvents);
      threadLedger.truncateSessionEventsFrom(turnToken.sessionId!, eventsRef.current, beforeSeq);
      authoritativeResetSessionRef.current = turnToken.sessionId!;
      eventsSessionIdRef.current = turnToken.sessionId!;
      eventsRef.current = keptEvents;
      autoHydratedHistoryBatchesRef.current.clear();
      if (restoreWorkspace) {
        const keptSet = new Set(keptBatchIds);
        setLocalHydratedBatches((prev) => prev.filter((b) => keptSet.has(b.batchId)));
        setHydratedBatchScenes([]);
        setHydratedBatchTotalCount(null);
        setLocalBatchFilter("all");
        unifiedMapLayerStore.truncateWorkspaceFromSeq(`agent:${turnToken.sessionId!}`, beforeSeq);
      }
      if (res?.aoi_restored) {
        void onSyncWorkingAoi?.();
      }
      await onAgentSessionTruncated?.({
        sessionId: turnToken.sessionId!,
        beforeSeq,
        keptBatchIds,
        restoreWorkspace,
        aoiRestored: Boolean(res?.aoi_restored),
        workspaceRestored: Boolean(res?.workspace_restored),
        cancelledTaskIds: res?.cancelled_task_ids ?? [],
      });
      if (!sessionGuard.stillCurrent(turnToken)) return;
      const [updatedRuns, updatedWork] = await Promise.all([
        bridge.agent.runsList(turnToken.sessionId!),
        bridge.agent.sessionWork
          ? bridge.agent.sessionWork(turnToken.sessionId!)
          : Promise.resolve(null),
      ]);
      if (!sessionGuard.stillCurrent(turnToken)) return;
      setRuns(updatedRuns);
      if (updatedWork) {
        setSessionWork(updatedWork);
      }
      setInputText(originalText);
      const wireAttachmentsToRestore =
        res?.reverted_attachments && res.reverted_attachments.length > 0
          ? res.reverted_attachments
          : originalAttachments;
      setComposerAttachments(fromWireAttachments(wireAttachmentsToRestore));
      setAttachmentError(null);
      setComposerFocusNonce((n) => n + 1);
    } catch (err: any) {
      if (prevActiveRunId) {
        setActiveRunId(prevActiveRunId);
      }
      setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
    }
  };

  // 向挂起的 ask_user_question 提交结构化回答并在同 run 原地恢复模型推理
  const handleQuestionSubmitAnswers = async (
    pending: { key: string; item: StreamQuestionCardItem },
    answers: AgentQuestionAnswer[],
    summaryZh: string
  ) => {
    const qId = pending.item.question_id;
    const primary = answers[0];
    const joinedValues = answers.flatMap((a) => a.values ?? []);
    const localSettled = {
      value: primary?.values?.[0] ?? primary?.custom_text ?? "answered",
      values: joinedValues,
      label: summaryZh,
      passive: false,
      answers,
      status: "answered" as const,
    };

    if (!isFixtureMode && bridge?.agent?.questionAnswer && qId) {
      if (submittingQuestionId) return;
      setSubmittingQuestionId(qId);
      setActionError(null);
      liveDeltaStore.setImmediate(null);
      try {
        await bridge.agent.questionAnswer(qId, answers, false);
        setAnsweredQuestionByKey((prev) => ({
          ...prev,
          [pending.key]: localSettled,
        }));
        setEvents((prev) =>
          prev.map((ev) =>
            ev.kind === "question_card" &&
            (ev.payload as { question_id?: string } | undefined)?.question_id === qId
              ? {
                  ...ev,
                  payload: {
                    ...(ev.payload as Record<string, unknown>),
                    status: "answered",
                    answers,
                    answer_summary_zh: summaryZh,
                  },
                }
              : ev
          )
        );
      } catch (err: any) {
        setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
      } finally {
        setSubmittingQuestionId((cur) => (cur === qId ? null : cur));
      }
      return;
    }

    setAnsweredQuestionByKey((prev) => ({
      ...prev,
      [pending.key]: localSettled,
    }));
    if (summaryZh.trim()) {
      await handleSendText(summaryZh);
    }
  };

  // 跳过挂起的 ask_user_question 并交还同一 run 继续推进
  const handleQuestionDismiss = async (pending: {
    key: string;
    item: StreamQuestionCardItem;
  }) => {
    const qId = pending.item.question_id;
    const localDismissed = {
      value: "__dismissed__",
      values: [],
      label: t("agent.question.dismissedBadge"),
      passive: true,
      answers: [] as AgentQuestionAnswer[],
      status: "dismissed" as const,
    };

    if (!isFixtureMode && bridge?.agent?.questionAnswer && qId) {
      if (submittingQuestionId) return;
      setSubmittingQuestionId(qId);
      setActionError(null);
      liveDeltaStore.setImmediate(null);
      try {
        await bridge.agent.questionAnswer(qId, [], true);
        setAnsweredQuestionByKey((prev) => ({
          ...prev,
          [pending.key]: localDismissed,
        }));
        setEvents((prev) =>
          prev.map((ev) =>
            ev.kind === "question_card" &&
            (ev.payload as { question_id?: string } | undefined)?.question_id === qId
              ? {
                  ...ev,
                  payload: {
                    ...(ev.payload as Record<string, unknown>),
                    status: "dismissed",
                    answers: [],
                    answer_summary_zh: null,
                  },
                }
              : ev
          )
        );
      } catch (err: any) {
        setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
      } finally {
        setSubmittingQuestionId((cur) => (cur === qId ? null : cur));
      }
      return;
    }

    setAnsweredQuestionByKey((prev) => ({
      ...prev,
      [pending.key]: localDismissed,
    }));
  };

  const activeRunIdRef = useRef(activeRunId);
  activeRunIdRef.current = activeRunId;
  const classifiedItemsRef = useRef(classifiedItems);
  classifiedItemsRef.current = classifiedItems;
  const handleEditResendTurnRef = useRef(handleEditResendTurn);
  handleEditResendTurnRef.current = handleEditResendTurn;
  const handleMcpAppSendMessage = useCallback(
    (text: string) => {
      const trimmed = text.trim();
      if (!trimmed) return;
      const clamped = trimmed.slice(0, MCP_APP_MAX_SEND_MESSAGE_CHARS);
      setInputText((prev) =>
        (prev.trim().length > 0 ? `${prev}\n${clamped}` : clamped).slice(
          0,
          MCP_APP_MAX_SEND_MESSAGE_CHARS,
        ),
      );
      setComposerFocusNonce((n) => n + 1);
    },
    [setInputText],
  );

  // Auto-route MCP App cards with displayMode === "aux_pane" into the right aux pane once per session.
  const autoOpenedAuxCardsRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    autoOpenedAuxCardsRef.current.clear();
  }, [activeSessionId]);
  useEffect(() => {
    for (const item of classifiedItems) {
      if (item.kind !== "tool_group") continue;
      const cards = extractMcpUiCardsFromToolRounds(item.rounds);
      for (const card of cards) {
        if (card.displayMode !== "aux_pane") continue;
        const key = `${activeSessionId ?? ""}::${card.connectorId}::${card.resourceUri}`;
        if (autoOpenedAuxCardsRef.current.has(key)) continue;
        autoOpenedAuxCardsRef.current.add(key);
        handleOpenAuxPane({
          connectorId: card.connectorId,
          resourceUri: card.resourceUri,
          title: card.title || card.toolName,
          toolName: card.toolName,
        });
      }
    }
  }, [activeSessionId, classifiedItems, handleOpenAuxPane]);

  // 重试指定运行（或最后一轮用户提问）
  const handleRetryTurn = useCallback(async (runId?: string) => {
    if (activeRunIdRef.current) return;
    if (activeSessionIdRef.current) {
      clearRetainedPartialsForSession(activeSessionIdRef.current);
    }
    const userMessages = classifiedItemsRef.current.filter(
      (it): it is StreamMessageItem => it.kind === "message" && it.role === "user"
    );
    const matched =
      (runId ? userMessages.find((m) => m.run_id === runId) : undefined) ??
      userMessages[userMessages.length - 1];
    if (!matched) return;
    const rawMatchedAtts =
      matched.context && typeof matched.context === "object"
        ? (matched.context as Record<string, unknown>).attachments
        : null;
    const matchedAttachments = Array.isArray(rawMatchedAtts)
      ? (rawMatchedAtts as WireAgentAttachment[])
      : [];
    await handleEditResendTurnRef.current(matched.seq, matched.text, matchedAttachments);
  }, []);

  const activeDownloadCount = useMemo(
    () =>
      countSessionActiveDownloads({
        activeSessionId,
        events,
        sessionWork,
        tasks: agentTasks,
      }),
    [activeSessionId, agentTasks, events, sessionWork]
  );

  // 取消当前 Run（点击瞬间立即冻结前后端双层计时器，仅中止 Agent 推理与阻塞工具，不影响下载中心传输）
  const handleCancelRun = useCallback(async () => {
    const targetRunId = activeRunIdRef.current;
    if (!targetRunId || !bridge?.agent) return;
    if (isFixtureMode) {
      setDemoNotice(t("agent.workbench.demoCancelUnavailable"));
      return;
    }
    const frozenNow = Date.now();
    if (activeSessionIdRef.current) {
      threadLedger.bumpAbortGeneration(activeSessionIdRef.current);
      capturePartialStreamOnTerminal(
        activeSessionIdRef.current,
        targetRunId,
        eventsSessionIdRef.current === activeSessionIdRef.current ? eventsRef.current : [],
        "cancelled"
      );
    }
    setCancellingRunFrozenAt((prev) =>
      prev[targetRunId] !== undefined ? prev : { ...prev, [targetRunId]: frozenNow }
    );
    liveDeltaStore.setImmediate((prev) =>
      prev && prev.runId === targetRunId
        ? { ...prev, thinkingStatus: prev.thinkingStatus === "thinking" ? "done" : prev.thinkingStatus }
        : prev
    );
    if (activeAcpSessionIdRef.current) {
      cancelPendingAcpQuestions();
      if (activeSessionIdRef.current) {
        threadLedger.bumpAbortGeneration(activeSessionIdRef.current);
      }
      try {
        await acpSessionCancel({ sessionId: activeAcpSessionIdRef.current });
      } catch (err: unknown) {
        setActionError(formatAcpShellError(err, t("agent.workbench.cancelRunFailed")));
      }
      setActiveRunId(null);
      return;
    }
    try {
      // 底层对应 agent_run_cancel
      await bridge.agent.runCancel(targetRunId);
    } catch {
      setCancellingRunFrozenAt((prev) => {
        if (prev[targetRunId] === undefined) return prev;
        const next = { ...prev };
        delete next[targetRunId];
        return next;
      });
      setActionError(t("agent.workbench.cancelRunFailed"));
    }
  }, [bridge?.agent, isFixtureMode, liveDeltaStore, t]);

  // 确认卡选择目录辅助函数
  const pickDirectoryForCard = async (): Promise<string | null> => {
    try {
      const res = await pickDirectory(t("agent.workbench.pickDirectory"));
      if (res && res.ok && res.path && res.path.trim().length > 0) {
        return res.path;
      }
      return null;
    } catch (err: any) {
      setActionError(explainActionError(err, t("agent.workbench.pickDirectoryFailed")));
      return null;
    }
  };

  // 确认卡：批准
  const handleApprovePlan = async (
    planId: string,
    baseSnapshot: unknown,
    outputDir?: string,
    options?: { nisarSubset?: boolean }
  ) => {
    if (isFixtureMode) {
      setDemoNotice(t("agent.workbench.demoNoEnqueue"));
      return;
    }
    if (isAcpPermissionPlanId(planId)) {
      const parsed = parseAcpPermissionPlanId(planId);
      if (!parsed) return;
      try {
        const snap = (baseSnapshot && typeof baseSnapshot === "object"
          ? (baseSnapshot as Record<string, unknown>)
          : {}) as Record<string, unknown>;
        const reqMeta = snap.acp_permission_request as
          | { options?: readonly AcpPermissionOption[] }
          | undefined;
        const optionId = resolveAcpPermissionOptionId(reqMeta?.options, "allow");
        await acpRespondPermission({
          sessionId: parsed.sessionId,
          requestId: parsed.requestId,
          decision: "allow",
          ...(optionId ? { optionId } : {}),
        });
        const matchingEv = eventsRef.current.find(
          (ev) =>
            ev.kind === "confirm_card" &&
            (ev.payload as Record<string, unknown>)?.plan_id === planId
        );
        const cardRunId =
          (matchingEv && matchingEv.payload && typeof matchingEv.payload === "object"
            ? String((matchingEv.payload as Record<string, unknown>).run_id || "")
            : "") ||
          activeAcpNormStateRef.current?.runId ||
          `acp-run-${Date.now().toString(36)}`;
        const progressEv = buildAcpPermissionResolutionProgressEvent(
          planId,
          cardRunId,
          "approved",
          activeAcpSeqRef.current++
        );
        setEvents((prev) => {
          const next = [...prev, progressEv];
          eventsRef.current = next;
          return next;
        });
      } catch (err: unknown) {
        setActionError(formatAcpShellError(err, t("agent.workbench.approveFailed")));
      }
      return;
    }
    if (!bridge?.agent) return;
    let optimisticDirToken: OptimisticLastDownloadDirToken | null = null;
    let planApproved = false;
    try {
      setActionError(null);
      if (typeof outputDir === "string" && outputDir.trim()) {
        optimisticDirToken = beginOptimisticLastDownloadDir(outputDir.trim());
      }
      const rawSnapshot =
        typeof options?.nisarSubset === "boolean" &&
        baseSnapshot &&
        typeof baseSnapshot === "object"
          ? { ...(baseSnapshot as Record<string, unknown>), nisar_subset: options.nisarSubset }
          : baseSnapshot;
      // 底层对应 agent_plan_approve (必须原样回传 snapshot)
      await bridge.agent.planApprove(planId, rawSnapshot, outputDir);
      planApproved = true;
      rememberApprovedOutputDir(planId, outputDir);
      rememberApprovedNisarSubset(planId, options?.nisarSubset);
      // 主动触发一次拉取最新 progress_card 事件
      if (activeSessionId) {
        const approveStamp = threadLedger.nextMonotonicStamp();
        const page = await bridge.agent.streamPoll(activeSessionId, cursorRef.current);
        if (page.events.length > 0) {
          cursorRef.current = page.cursor;
          const pageMeta = (page as { ledger_meta?: SessionLedgerMeta | null }).ledger_meta ?? null;
          const approveFence = threadLedger.getSessionEntryFence(activeSessionId);
          setEvents((prev) => {
            const reconciled = reconcileStreamEventsWithLedger(
              threadLedger,
              activeSessionId,
              prev,
              page.events,
              {
                requestedAt: approveStamp,
                entryFenceMs: approveFence,
                mode: "incremental",
                ledgerMeta: pageMeta,
              }
            );
            if (reconciled.blocked) return prev;
            eventsSessionIdRef.current = activeSessionId;
            eventsRef.current = reconciled.events as AgentStreamEvent[];
            return reconciled.events as AgentStreamEvent[];
          });
        }
      }
    } catch (err: any) {
      if (!planApproved && optimisticDirToken) {
        rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
      }
      setActionError(explainActionError(err, t("agent.workbench.approveFailed")));
    }
  };

  // 确认卡：已失效计划一键重新生成（防并发/防误作废当前待决卡/防连点）
  const regenerateBlocked =
    Boolean(activeRunId) ||
    Boolean(activeRunParkedForConfirm) ||
    Boolean(activeRunParkedForQuestion) ||
    isSteering ||
    regenInFlight;

  const handleRegeneratePlan = (cardItem: StreamConfirmCardItem) => {
    if (isFixtureMode) {
      setDemoNotice(t("agent.workbench.demoNoEnqueue"));
      return;
    }
    if (regenerateBlocked || regenInFlightRef.current) {
      return;
    }
    regenInFlightRef.current = true;
    setRegenInFlight(true);
    const nonEmpty = (val: unknown): string | null =>
      typeof val === "string" && val.trim().length > 0 ? val.trim() : null;
    const snap = (cardItem.snapshot ?? {}) as unknown as Record<string, unknown>;
    const srcLabel =
      nonEmpty(snap.source_display_name_zh) ??
      nonEmpty(snap.source) ??
      "";
    const rangeObj =
      snap.range && typeof snap.range === "object"
        ? (snap.range as Record<string, unknown>)
        : null;
    const aoiName = rangeObj ? nonEmpty(rangeObj.aoi_name) : null;
    const wantSubset = snap.nisar_subset === true || snap.subset_mode === "aoi_subset";
    const freqs = Array.isArray(snap.selected_frequencies)
      ? snap.selected_frequencies.map(nonEmpty).filter((s): s is string => s !== null).join("+")
      : "";
    const freq = freqs || nonEmpty(snap.selected_frequency) || "";
    const pols = Array.isArray(snap.selected_polarizations)
      ? snap.selected_polarizations.map(nonEmpty).filter(Boolean).join("+")
      : "";
    const details: string[] = [];
    if (srcLabel) details.push(`数据源：${srcLabel}`);
    if (aoiName) details.push(`研究区：${aoiName}`);
    if (wantSubset) details.push("按 AOI 范围裁剪");
    if (freq) details.push(`频段 ${freq}`);
    if (pols) details.push(`极化 ${pols}`);
    const prompt =
      details.length > 0
        ? `请基于已选条件重新生成刚才已失效的下载计划（${details.join("，")}），不要跳过确认卡。`
        : "请重新生成刚才已失效的下载计划，不要跳过确认卡。";
    void handleSendText(prompt, {
      clearComposerOnSuccess: false,
      clearAttachmentsOnSuccess: false,
    }).finally(() => {
      regenInFlightRef.current = false;
      setRegenInFlight(false);
    });
  };

  // 确认卡：拒绝
  const handleRejectPlan = async (planId: string) => {
    if (isFixtureMode) {
      setDemoNotice(t("agent.workbench.demoNoReject"));
      return;
    }
    if (isAcpPermissionPlanId(planId)) {
      const parsed = parseAcpPermissionPlanId(planId);
      if (!parsed) return;
      try {
        const matchingEv = eventsRef.current.find(
          (ev) =>
            ev.kind === "confirm_card" &&
            (ev.payload as Record<string, unknown>)?.plan_id === planId
        );
        const snap =
          matchingEv && matchingEv.payload && typeof matchingEv.payload === "object"
            ? ((matchingEv.payload as Record<string, unknown>).snapshot as
                | Record<string, unknown>
                | undefined)
            : undefined;
        const reqMeta = snap?.acp_permission_request as
          | { options?: readonly AcpPermissionOption[] }
          | undefined;
        const optionId = resolveAcpPermissionOptionId(reqMeta?.options, "reject");
        await acpRespondPermission({
          sessionId: parsed.sessionId,
          requestId: parsed.requestId,
          decision: "reject",
          ...(optionId ? { optionId } : {}),
        });
        const cardRunId =
          (matchingEv && matchingEv.payload && typeof matchingEv.payload === "object"
            ? String((matchingEv.payload as Record<string, unknown>).run_id || "")
            : "") ||
          activeAcpNormStateRef.current?.runId ||
          `acp-run-${Date.now().toString(36)}`;
        const progressEv = buildAcpPermissionResolutionProgressEvent(
          planId,
          cardRunId,
          "rejected",
          activeAcpSeqRef.current++
        );
        setEvents((prev) => {
          const next = [...prev, progressEv];
          eventsRef.current = next;
          return next;
        });
      } catch (err: unknown) {
        setActionError(formatAcpShellError(err, t("agent.workbench.rejectFailed")));
      }
      return;
    }
    if (!bridge?.agent) return;
    try {
      setActionError(null);
      // 底层对应 agent_plan_reject
      await bridge.agent.planReject(planId);
      if (activeSessionId) {
        const rejectStamp = threadLedger.nextMonotonicStamp();
        const page = await bridge.agent.streamPoll(activeSessionId, cursorRef.current);
        if (page.events.length > 0) {
          cursorRef.current = page.cursor;
          const pageMeta = (page as { ledger_meta?: SessionLedgerMeta | null }).ledger_meta ?? null;
          const rejectFence = threadLedger.getSessionEntryFence(activeSessionId);
          setEvents((prev) => {
            const reconciled = reconcileStreamEventsWithLedger(
              threadLedger,
              activeSessionId,
              prev,
              page.events,
              {
                requestedAt: rejectStamp,
                entryFenceMs: rejectFence,
                mode: "incremental",
                ledgerMeta: pageMeta,
              }
            );
            if (reconciled.blocked) return prev;
            eventsSessionIdRef.current = activeSessionId;
            eventsRef.current = reconciled.events as AgentStreamEvent[];
            return reconciled.events as AgentStreamEvent[];
          });
        }
      }
    } catch (err: any) {
      setActionError(explainActionError(err, t("agent.workbench.rejectFailed")));
    }
  };

  // 确认卡：自动执行计划取消调用链
  const handleCancelAuto = async (
    planId: string,
    runId: string,
    createdTaskIds: string[]
  ) => {
    const runLive =
      runId === activeRunId ||
      runs.some((r) => r.run_id === runId && r.status === "running");

    if (isFixtureMode) {
      const plan = planAutoCancel({
        runId,
        runLive,
        createdTaskIds,
        tasks: agentTasks,
      });
      const outcomeText = autoCancelOutcomeText(
        {
          runCancelled: plan.cancelRun,
          cancelledTaskIds: plan.cancelTasks.map((t) => t.taskId),
          failedTaskIds: [],
          skipped: plan.skipped,
        },
        agentTasks
      );
      setAutoCancelOutcomes((prev) => ({ ...prev, [planId]: outcomeText }));
      return;
    }

    const outcome = await executeAutoCancel(
      {
        runLive,
        getFreshTasks: async () => {
          if (refreshAgentTasks) {
            return await refreshAgentTasks();
          }
          return agentTasks;
        },
        runCancel: async (targetRunId) => {
          if (!bridge?.agent) {
            throw new Error(t("agent.workbench.bridgeUnavailable"));
          }
          if (activeSessionIdRef.current) {
            threadLedger.bumpAbortGeneration(activeSessionIdRef.current);
            capturePartialStreamOnTerminal(
              activeSessionIdRef.current,
              targetRunId,
              eventsSessionIdRef.current === activeSessionIdRef.current ? eventsRef.current : [],
              "cancelled"
            );
          }
          return await bridge.agent.runCancel(targetRunId);
        },
        cancelTask: async (taskId, revision) => {
          if (!onTaskAction) {
            throw new Error(t("agent.workbench.taskActionUnavailable"));
          }
          await onTaskAction(taskId, revision, "cancel");
        },
      },
      {
        runId,
        createdTaskIds,
      }
    );

    if (outcome.runCancelled && activeRunId === runId) {
      setActiveRunId(null);
    }

    setAutoCancelOutcomes((prev) => ({ ...prev, [planId]: outcome.outcomeText }));
  };

  // 弱双向同步 AOI
  const handleApplyAoiToWorkbench = (proposedAoi: Bbox, aoiName?: string) => {
    const resolved = resolveAoiSync(workbenchAoi, proposedAoi, true);
    if (resolved && onUpdateWorkbenchAoi) {
      onUpdateWorkbenchAoi(resolved, aoiName);
    }
  };

  const currentSession = useMemo(() => {
    return resolveActiveSession(sessions, activeSessionId);
  }, [sessions, activeSessionId]);

  useEffect(() => {
    onActiveSessionTitleChange?.(currentSession?.title ?? null);
  }, [currentSession?.title, onActiveSessionTitleChange]);

  // 真实绑定 Alt + ↑ / ↓ 切换相邻会话
  useEffect(() => {
    const onAltArrow = (e: KeyboardEvent) => {
      if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
      if (sessions.length === 0) return;
      e.preventDefault();
      const idx = sessions.findIndex((s) => s.session_id === activeSessionId);
      let nextIdx = 0;
      if (idx === -1) {
        nextIdx = e.key === "ArrowDown" ? 0 : sessions.length - 1;
      } else if (e.key === "ArrowDown") {
        nextIdx = (idx + 1) % sessions.length;
      } else {
        nextIdx = (idx - 1 + sessions.length) % sessions.length;
      }
      const nextSession = sessions[nextIdx];
      if (nextSession) {
        void closeActiveAcpSessionRef.current();
        threadLedger.recordSessionEntry(nextSession.session_id);
        lastFencedSessionIdRef.current = nextSession.session_id;
        setActiveSessionId(nextSession.session_id);
        onActiveSessionChange?.(nextSession.session_id);
      }
    };
    window.addEventListener("keydown", onAltArrow);
    return () => window.removeEventListener("keydown", onAltArrow);
  }, [sessions, activeSessionId, onActiveSessionChange]);

  const renderSidePanel = () => {
    if (!isPanelOpen) return null;
    const isVisuallyCollapsed = panelMode === "docked" && (dragPanelCollapsed || panelClosingAnim);
    const panelMotionMode =
      panelMode !== "docked"
        ? "button"
        : isDraggingSeparator
          ? (dragSnapTransition ? "drag" : "live")
          : panelTransitionSource;
    const renderedWidth =
      panelMode === "docked" && effectivePanelWidth !== null
        ? (isVisuallyCollapsed ? 0 : effectivePanelWidth)
        : null;
    return (
      <aside
        data-panel-motion={panelMotionMode}
        data-panel-collapsed={isVisuallyCollapsed ? "true" : "false"}
        className={cn(
          "side-panel sp-side-panel-shell flex flex-col min-w-0 min-h-0 bg-sp-surface z-30 overflow-hidden",
          panelMode === "overlay"
            ? viewportWidth < 1000
              ? "absolute inset-0 z-30 w-full h-full bg-sp-surface"
              : "fixed right-0 top-12 bottom-0 w-[420px] max-w-full shadow-modal border-l border-sp-line"
            : cn("relative h-full border-l", isVisuallyCollapsed ? "border-transparent" : "border-sp-line"),
          isDraggingSeparator && "pointer-events-none select-none"
        )}
        style={renderedWidth !== null ? { width: `${renderedWidth}px` } : undefined}
        aria-label={t("agent.workbench.sidePanel")}
      >
        {/* 面板头部：单层半透明磨砂悬浮胶囊（无双层白底嵌套，100% 高度让渡给地图） */}
        <div
          data-testid="agent-split-panel-header"
          className="panel-head sp-side-panel-content absolute top-3 left-1/2 -translate-x-1/2 z-[760] flex h-8 w-max max-w-[calc(100%-8.5rem)] items-center gap-0.5 rounded-full border border-black/10 dark:border-white/15 bg-white/75 dark:bg-zinc-900/72 px-1 shadow-sm backdrop-blur-md select-none"
        >
          <AdaptivePanelPillNavbar
            panelTab={panelTab === "map" && dockMode === "full" ? "results" : panelTab}
            onSelectTab={(nextTab) => {
              if (nextTab === "results") {
                setPanelTab("map");
                setDockMode("full");
              } else if (nextTab === "map") {
                setPanelTab("map");
                setDockMode((prev) => (prev === "full" ? "split" : prev));
              } else if (isAuxPanelTab(nextTab)) {
                setAuxPaneTabs((prev) => touchAuxPaneTab(prev, nextTab));
                setPanelTab(nextTab);
              } else {
                setPanelTab(nextTab);
              }
            }}
            mapLabel={t("agent.workbench.map")}
            resultsLabel={t("agent.workbench.resultsList", {
              count:
                effectiveBatchTotalCount && effectiveBatchTotalCount > effectiveScenes.length
                  ? `${effectiveScenes.length}/${effectiveBatchTotalCount}`
                  : effectiveScenes.length,
            })}
            taskTitle={t("agent.workbench.tasksTitle", { count: agentTasks.length })}
            taskLabel={t("agent.workbench.workAndResults", { count: sessionTaskCount })}
            filesLabel={t("agent.filesPanel.tabLabel")}
            auxTabs={auxPaneTabs}
            onCloseAuxTab={handleCloseAuxPane}
            closeAuxTabLabel={t("agent.mcpApps.closeAuxPane")}
          />

          {panelMode === "docked" ? (
            <button
              type="button"
              data-testid="btn-collapse-split-panel"
              aria-label={t("agent.workbench.collapsePanel")}
              title={t("agent.workbench.collapsePanel")}
              onClick={() => handleClosePanel("button")}
              className="flex h-6 w-6 items-center justify-center rounded-full text-sp-text/75 dark:text-zinc-300 hover:bg-black/[0.06] dark:hover:bg-white/10 hover:text-sp-text cursor-pointer transition-colors shrink-0"
            >
              <ChevronRight className="w-3.5 h-3.5" strokeWidth={2} />
            </button>
          ) : (
            <button
              type="button"
              aria-label={t("agent.workbench.closePanel")}
              title={t("agent.workbench.closePanel")}
              onClick={() => handleClosePanel("button")}
              className="flex h-6 w-6 items-center justify-center rounded-full text-sp-text-secondary hover:text-sp-text hover:bg-black/[0.06] dark:hover:bg-white/10 cursor-pointer transition-colors shrink-0"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          )}
        </div>

        {/* 面板内容（地图占满 100% 高度；清单/任务保留顶部避让以免被悬浮药丸遮挡） */}
        <div
          data-testid="eo-session-pane-well"
          className={cn(
            "sp-side-panel-content flex-1 min-h-0 flex flex-col overflow-hidden",
            panelTab !== "map" && "mx-2 mb-2 mt-14 eo-inset-well"
          )}
        >
          {panelTab === "map" && (
            <div
              ref={splitContainerColumnRef}
              className="flex flex-1 min-h-0 flex-col w-full overflow-hidden"
            >
              <div
                className={cn(
                  "relative w-full overflow-hidden bg-slate-100 dark:bg-black",
                  dockMode === "full" ? "hidden" : "flex-1 min-h-[180px]"
                )}
              >
                <WorkbenchMap
                  key="agent-map-unified"
                  mapWorkspaceId={agentMapWorkspaceId}
                  sessionResetKey={`${activeSessionId ?? "draft"}:${newChatNonce ?? 0}`}
                  isVisible={Boolean(isPanelOpen && !isVisuallyCollapsed && panelTab === "map" && dockMode !== "full")}
                  declutter
                  chrome="panel"
                  resizeSuspended={resizeSuspended || isDraggingSeparator || isDraggingDockSeparator || dockMode === "full"}
                  disableSceneHoverCard
                  hasExternalTopRightToolbar={effectiveScenes.length > 0 || Boolean(workbenchAoi) || hasAgentAnalyticalLayers || hasMapPreviewAvailable}
                  topOverlayOffsetClass="top-3"
                  stackPopoverTopClass={effectiveScenes.length > 0 || Boolean(workbenchAoi) || hasAgentAnalyticalLayers || hasMapPreviewAvailable ? "top-24" : "top-14"}
                  fitScope="aoi-and-results"
                  lockViewportOnSceneChange={true}
                  popupTitleMode="display_name"
                  hideDownloadEntry
                  bbox={workbenchAoi}
                  aoiBbox={workbenchAoi}
                  aoiGeometry={workingGeometry}
                  tiandituToken={tiandituToken}
                  adminPreviewGeometry={adminBoundaryPreview?.geometry ?? null}
                  adminPreviewIsBboxFallback={Boolean(adminBoundaryPreview?.isBboxFallback)}
                  aoiName={aoiLabel}
                  geodataRasterOverlay={geodataRasterOverlay}
                  strictWorkspaceAoi={true}
                  orbitLabels={{ ...ORBIT_LEGEND_LABELS_EN, heading: "Orbit direction" }}
                  scenes={agentGrouping.mapVisibleScenes}
                  focusBoundsRequest={localFocusBoundsRequest}
                  selectedSceneId={
                    (selectedSceneObj?.scene_id ?? selectedSceneId)
                      ? (identityIndex.toIdentity.get(selectedSceneObj?.scene_id ?? selectedSceneId!) ??
                          (selectedSceneObj?.scene_id ?? selectedSceneId))
                      : null
                  }
                  hoveredSceneId={
                    hoveredSceneId
                      ? (identityIndex.toIdentity.get(hoveredSceneId) ?? hoveredSceneId)
                      : null
                  }
                  preview={mapPreviewState}
                  pinnedPreviews={mapPreviewEnabled ? pinnedPreviews : []}
                  onPinnedPreviewError={handlePinnedPreviewError}
                  previewTileLayer={activePreviewTileLayer}
                  activePreviewProductKey={activePreviewKey}
                  previewBbox={
                    mapPreviewEnabled && hasMapPreviewAvailable ? selectedScenePreviewBbox : null
                  }
                  previewGeometry={
                    mapPreviewEnabled && hasMapPreviewAvailable
                      ? ((selectedSceneObj?.footprint_geojson as any) ?? null)
                      : null
                  }
                  stackScenesFor={visibleAgentStackScenesFor}
                  onSceneSelect={(s: any) => {
                    const nextId = typeof s === "string" ? s : s?.scene_id || null;
                    handleSceneSelectFromMap(nextId);
                    if (nextId) {
                      setLocateRequest((prev) => ({ sceneId: nextId, seq: (prev?.seq ?? 0) + 1 }));
                      setDockMode((prev) => (prev === "collapsed" ? "split" : prev));
                    }
                  }}
                  drawMode={drawMode}
                  drawActive={drawActive}
                  onDrawModeChange={onDrawModeChange || (() => {})}
                  onDrawActiveChange={onDrawActiveChange || (() => {})}
                  onEditingVerticesChange={setSplitMapEditingVertices}
                  onClearLayers={onClearLayers || (() => {})}
                  onRectDraw={onRectDraw || (() => {})}
                  onPolygonDraw={onPolygonDraw || (() => {})}
                  onPointDraw={onPointDraw || (() => {})}
                  onVectorAoiImported={
                    onUpdateWorkbenchAoi
                      ? (geometry, bbox, label) => {
                          onUpdateWorkbenchAoi(bbox, label, geometry, activeSessionIdRef.current || null);
                        }
                      : undefined
                  }
                  layerKey={mapLayerKey}
                  onLayerChange={onMapLayerChange || (() => {})}
                  globeToggleEnabled
                  globeMode={splitMapGlobeMode}
                  onGlobeModeChange={handleSplitMapGlobeModeChange}
                  terrainEnabled={mapTerrainEnabled}
                  onTerrainEnabledChange={onMapTerrainEnabledChange}
                  placeLabelMode={mapPlaceLabelMode}
                  onPlaceLabelModeChange={onMapPlaceLabelModeChange}
                  worldBoundaryEnabled={mapWorldBoundaryEnabled}
                  onWorldBoundaryEnabledChange={onMapWorldBoundaryEnabledChange}
                  globeRuntimeLoader={globeRuntimeLoader}
                  globeImageLoader={globeImageLoader}
                  onOpenTileDownloadWorkbench={onOpenTileDownloadWorkbench}
                  swipeLeftLayer={swipeLeftLayer}
                  swipeRightLayer={swipeRightLayer}
                  swipePosition={swipePosition}
                  onSwipePositionChange={setSwipePosition}
                  onClearSwipe={clearSwipe}
                />

                {/* Split-map top-right action strip (keeps bottom-left clean with legend + coordinates only) */}
                {(effectiveScenes.length > 0 || Boolean(workbenchAoi) || hasAgentAnalyticalLayers || hasMapPreviewAvailable) && (
                  <div
                    data-testid="agent-map-top-toolbar"
                    className="pointer-events-none absolute top-12 right-3 z-[635] flex max-w-[calc(100%-4.5rem)] flex-wrap items-center justify-end gap-1.5"
                  >
                    {effectiveScenes.length === 0 && (Boolean(workbenchAoi) || hasAgentAnalyticalLayers) && (
                      <span
                        data-testid="agent-map-provenance-badge"
                        className="pointer-events-auto h-7 px-2.5 rounded-full border border-sp-line bg-sp-surface/95 text-xs font-medium text-sp-text inline-flex items-center gap-1.5 shadow-overlay backdrop-blur-md select-none"
                      >
                        <Layers className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" aria-hidden="true" />
                        <span>
                          {hasAgentAnalyticalLayers
                            ? t("agent.workbench.mapProvenanceLayers", {
                                count: agentAnalyticalLayerCount,
                              })
                            : t("agent.workbench.mapProvenanceStudyArea")}
                        </span>
                      </span>
                    )}
                    {(effectiveScenes.length > 0 || Boolean(workbenchAoi) || hasAgentAnalyticalLayers) && (
                      <button
                        type="button"
                        data-testid="btn-agent-fit-bounds"
                        onClick={() =>
                          fitScenesOrAoiBounds(
                            agentGrouping.mapVisibleScenes.length > 0
                              ? agentGrouping.mapVisibleScenes
                              : effectiveScenes
                          )
                        }
                        title={t("agent.multiBatch.fitMapExtent")}
                        className="pointer-events-auto h-7 px-2.5 rounded-full border border-sp-line bg-sp-surface/95 text-xs font-medium text-sp-text-secondary hover:text-sp-text inline-flex items-center gap-1.5 shadow-overlay backdrop-blur-md transition-colors cursor-pointer"
                      >
                        <LocateFixed className="h-3.5 w-3.5" />
                        <span>{t("agent.multiBatch.fitMapExtent")}</span>
                      </button>
                    )}
                    {onOpenInMapWorkbench && (effectiveScenes.length > 0 || Boolean(workbenchAoi) || hasAgentAnalyticalLayers) && (
                      <button
                        type="button"
                        data-testid="btn-sync-agent-to-workbench"
                        onClick={() =>
                          void onOpenInMapWorkbench(
                            effectiveActiveResourceId,
                            effectiveActiveBatchId
                          )
                        }
                        title={t("agent.workbench.syncToMapWorkbenchTitle")}
                        className="pointer-events-auto h-7 px-2.5 rounded-full border border-sp-line bg-sp-surface/95 text-xs font-medium text-sp-text-secondary hover:text-sp-text inline-flex items-center gap-1.5 shadow-overlay backdrop-blur-md transition-colors cursor-pointer"
                      >
                        <ExternalLink className="h-3.5 w-3.5" />
                        <span>{t("agent.workbench.syncToMapWorkbench")}</span>
                      </button>
                    )}
                    {hasMapPreviewAvailable && (
                      <button
                        type="button"
                        data-testid="btn-toggle-map-preview"
                        onClick={() => setMapPreviewEnabled((prev) => !prev)}
                        title={
                          mapPreviewEnabled
                            ? t("agent.workbench.hideMapPreviewTitle")
                            : t("agent.workbench.showMapPreviewTitle")
                        }
                        className={cn(
                          "pointer-events-auto h-7 px-2.5 rounded-full border text-xs font-medium inline-flex items-center gap-1.5 shadow-overlay backdrop-blur-md transition-colors cursor-pointer",
                          mapPreviewEnabled
                            ? "border-transparent bg-sp-accent-fill text-sp-accent-ink"
                            : "border-sp-line bg-sp-surface/95 text-sp-text-secondary hover:text-sp-text"
                        )}
                      >
                        {mapPreviewEnabled ? (
                          <Eye className="h-3.5 w-3.5" />
                        ) : (
                          <EyeOff className="h-3.5 w-3.5" />
                        )}
                        <span>
                          {mapPreviewEnabled
                            ? t("agent.workbench.mapPreviewOn")
                            : t("agent.workbench.mapPreviewOff")}
                        </span>
                      </button>
                    )}
                  </div>
                )}

                {/* 地图底部统一数据坞收拢胶囊（位于底栏坐标/比例尺上方安全区，点击展开同屏/全屏数据坞） */}
                {effectiveScenes.length > 0 && dockMode === "collapsed" && !splitMapEditingVertices && (
                  <div
                    data-testid="agent-map-bottom-dock-slot"
                    className={cn(
                      "pointer-events-none absolute inset-x-0 bottom-12 z-[635] flex justify-center pl-[176px]",
                      splitMapGlobeMode ? "pr-14" : "pr-4"
                    )}
                  >
                    <div
                      data-testid="agent-map-bottom-dock"
                      className="pointer-events-auto flex min-w-0 max-w-full items-center gap-2 rounded-full border border-sp-line bg-sp-surface/95 px-3 py-1 text-xs text-sp-text shadow-overlay backdrop-blur-md"
                    >
                      <Layers className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
                      <span className="min-w-0 truncate font-medium tabular-nums">
                        {effectiveBatchCollection.batches.length > 1
                          ? t("agent.multiBatch.dockSummaryMulti", {
                              datasets: effectiveBatchCollection.batches.length,
                              count:
                                effectiveBatchCollection.combinedTotalCount ||
                                effectiveScenes.length,
                            })
                          : t("agent.multiBatch.dockSummarySingle", {
                              count: effectiveBatchTotalCount ?? effectiveScenes.length,
                            })}
                      </span>
                      <button
                        type="button"
                        data-testid="btn-expand-map-split-dock"
                        onClick={() => setDockMode("split")}
                        className="inline-flex items-center gap-0.5 rounded-full bg-sp-hover px-2 py-0.5 font-medium text-sp-text hover:opacity-85 cursor-pointer shrink-0 whitespace-nowrap"
                      >
                        <span>{t("agent.multiBatch.expandSplitList")}</span>
                        <ChevronUp className="h-3 w-3" />
                      </button>
                    </div>
                  </div>
                )}
              </div>

              {/* 地图框与底部结果坞横向可拖拽分割条（悬停浮现同款双横线胶囊提示） */}
              {dockMode === "split" && (
                <div
                  data-testid="agent-dock-resize-handle"
                  role="separator"
                  aria-orientation="horizontal"
                  aria-label={t("agent.workbench.resizeDockAria")}
                  title={t("agent.workbench.resizeDockAria")}
                  tabIndex={0}
                  onDoubleClick={() => {
                    setDockMode("collapsed");
                    setDockSplitRatio(0.45);
                  }}
                  onPointerDown={(e) => {
                    if (e.button !== 0) return;
                    const container = splitContainerColumnRef.current;
                    if (!container) return;
                    e.preventDefault();
                    const rect = container.getBoundingClientRect();
                    if (rect.height <= 0) return;
                    cleanupDockSeparatorDragRef.current?.();
                    const handle = e.currentTarget;
                    const pointerId = e.pointerId;
                    const prevBodyCursor = typeof document !== "undefined" ? document.body.style.cursor : "";
                    const prevBodyUserSelect = typeof document !== "undefined" ? document.body.style.userSelect : "";
                    if (typeof document !== "undefined") {
                      document.body.style.cursor = "row-resize";
                      document.body.style.userSelect = "none";
                    }
                    try {
                      handle.setPointerCapture(pointerId);
                    } catch {
                      // ignore
                    }
                    setIsDraggingDockSeparator(true);
                    let latestRatio = dockSplitRatio;
                    let cleanedUp = false;
                    const onMove = (ev: PointerEvent) => {
                      const nextRatio = Math.max(
                        0,
                        Math.min(0.75, (rect.bottom - ev.clientY) / rect.height)
                      );
                      latestRatio = nextRatio;
                      setDockSplitRatio(nextRatio);
                    };
                    const finishDrag = (updateState: boolean) => {
                      if (cleanedUp) return;
                      cleanedUp = true;
                      if (cleanupDockSeparatorDragRef.current === teardownOnUnmount) {
                        cleanupDockSeparatorDragRef.current = null;
                      }
                      window.removeEventListener("pointermove", onMove);
                      window.removeEventListener("pointerup", onDragEnd);
                      window.removeEventListener("pointercancel", onDragEnd);
                      window.removeEventListener("blur", onDragEnd);
                      handle.removeEventListener("lostpointercapture", onDragEnd);
                      if (typeof document !== "undefined") {
                        document.body.style.cursor = prevBodyCursor;
                        document.body.style.userSelect = prevBodyUserSelect;
                      }
                      try {
                        if (typeof handle.hasPointerCapture !== "function" || handle.hasPointerCapture(pointerId)) {
                          handle.releasePointerCapture(pointerId);
                        }
                      } catch {
                        // ignore
                      }
                      if (!updateState) return;
                      setIsDraggingDockSeparator(false);
                      if (latestRatio < 0.16) {
                        setDockMode("collapsed");
                        setDockSplitRatio(0.45);
                      }
                    };
                    const onDragEnd = () => finishDrag(true);
                    const teardownOnUnmount = () => finishDrag(false);
                    cleanupDockSeparatorDragRef.current = teardownOnUnmount;
                    window.addEventListener("pointermove", onMove);
                    window.addEventListener("pointerup", onDragEnd);
                    window.addEventListener("pointercancel", onDragEnd);
                    window.addEventListener("blur", onDragEnd);
                    handle.addEventListener("lostpointercapture", onDragEnd);
                  }}
                  className="group relative z-[750] flex h-2 w-full shrink-0 cursor-row-resize items-center justify-center outline-none select-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                >
                  <div
                    className={cn(
                      "h-px w-full transition-colors duration-fast ease-sp",
                      isDraggingDockSeparator
                        ? "bg-sp-line"
                        : "bg-sp-line/70 group-hover:bg-sp-line group-focus-visible:bg-sp-line"
                    )}
                  />
                  <span
                    aria-hidden="true"
                    data-testid="cds-split-pill-horizontal"
                    className={cn(
                      "cds-split-pill-horizontal",
                      isDraggingDockSeparator && "is-dragging"
                    )}
                  >
                    <span />
                    <span />
                  </span>
                </div>
              )}

              {/* 三态统一底部数据坞：split (可调分屏) / full (全屏覆盖地图框，保留地图状态) */}
              {(dockMode === "split" || dockMode === "full") && (
                <div
                  data-testid="agent-map-split-results-pane"
                  style={
                    dockMode === "split"
                      ? { height: `${Math.round(dockSplitRatio * 100)}%` }
                      : undefined
                  }
                  className={cn(
                    "flex flex-col bg-sp-card",
                    dockMode === "full"
                      ? "flex-1 min-h-0 pt-12 border-t-0"
                      : "min-h-0 max-h-[75%] shrink-0 overflow-hidden"
                  )}
                >
                  {effectiveScenes.length === 0 ? (
                    <div className="flex flex-1 min-h-0 items-center justify-center p-4 overflow-hidden">
                      {dockMode === "split" ? (
                        <EmptyState
                          kind="first-use"
                          size="card"
                          visual={<EmptyStateIcon name="layers" size={22} />}
                          title={t("agent.workbench.noResults")}
                          className="w-full max-w-md"
                        />
                      ) : (
                        <EmptyState
                          kind="first-use"
                          size="page"
                          visual={<EmptyStateWireframe variant="scene-list" showAccentAction />}
                          title={t("agent.workbench.noResults")}
                          description={t("agent.workbench.emptyResultsGuide")}
                        />
                      )}
                    </div>
                  ) : (
                    <AgentUnifiedResultsDeck
                      scenes={effectiveScenes}
                      totalCount={effectiveBatchTotalCount}
                      batches={effectiveBatchCollection.batches}
                      activeFilter={effectiveBatchCollection.activeFilter}
                      combinedCount={
                        effectiveBatchCollection.combinedTotalCount ||
                        effectiveBatchCollection.combinedSceneCount ||
                        effectiveScenes.length
                      }
                      sourceNames={sourceNames}
                      batchLabelsById={batchLabelsById}
                      onSelectFilter={handleSelectDatasetFilter}
                      defaultBatchId={effectiveActiveBatchId}
                      resolveBatchIdForScene={resolveBatchIdForScene}
                      rowStates={effectiveRowStates}
                      tasksById={tasksById}
                      sessionTasks={agentTasks.filter((tk) =>
                        agentCreatedTaskIds(events).includes(tk.task_id)
                      )}
                      onTaskAction={onTaskAction}
                      onOpenDownloadCenter={onOpenDownloadCenter}
                      selectedSceneId={selectedSceneId}
                      locateRequest={locateRequest}
                      onSelectScene={(id) => {
                        onSelectScene?.(id);
                        const target = id
                          ? effectiveScenes.find((s) => s.scene_id === id)
                          : null;
                        if (
                          target?.footprint_bbox &&
                          !(isContinentalPassSpan(target) && Boolean(workbenchAoi))
                        ) {
                          triggerFocusBounds(target.footprint_bbox);
                        }
                      }}
                      onHoverSceneChange={setHoveredSceneId}
                      checkedSceneIds={checkedSceneIds}
                      onToggleCheckScene={onToggleCheckScene}
                      onToggleCheckAll={onToggleCheckAll}
                      onRowAction={onRowAction}
                      isPreviewPinnedFor={(id) => mapPreviewEnabled && pinnedPreviewIds.has(id)}
                      onTogglePinPreview={(sc) => {
                        togglePinPreviewScene(sc);
                        setMapPreviewEnabled(true);
                        if (dockMode === "full") {
                          setDockMode("split");
                        }
                      }}
                      onPreviewScene={(sc) => {
                        togglePinPreviewScene(sc);
                        setMapPreviewEnabled(true);
                        if (dockMode === "full") {
                          setDockMode("split");
                        }
                      }}
                      creatingItemIds={creatingItemIds}
                      onDownloadChecked={onDownloadChecked}
                      downloadBusy={downloadBusy}
                      onOpenInMapWorkbench={
                        onOpenInMapWorkbench
                          ? () =>
                              void onOpenInMapWorkbench(
                                effectiveActiveResourceId,
                                effectiveActiveBatchId
                              )
                          : undefined
                      }
                      isFullscreenDock={dockMode === "full"}
                      onToggleFullscreenDock={() =>
                        setDockMode((prev) => (prev === "full" ? "split" : "full"))
                      }
                      onCollapseSplit={() => setDockMode("collapsed")}
                      grouping={agentGrouping}
                      batchViewKey={agentGroupingBatchId}
                      sortState={agentResultsSortState}
                      onSortStateChange={setAgentResultsSortState}
                    />
                  )}
                </div>
              )}
            </div>
          )}

          {panelTab === "results" && (
            <div className="flex flex-col flex-1 min-h-0 w-full overflow-hidden rounded-lg bg-sp-card border border-sp-line">
              {effectiveScenes.length === 0 ? (
                <div className="flex flex-1 items-center justify-center p-6">
                  <EmptyState
                    kind="first-use"
                    size="page"
                    visual={<EmptyStateWireframe variant="scene-list" showAccentAction />}
                    title={t("agent.workbench.noResults")}
                    description={t("agent.workbench.emptyResultsGuide")}
                  />
                </div>
              ) : (
                <AgentUnifiedResultsDeck
                  scenes={effectiveScenes}
                  totalCount={effectiveBatchTotalCount}
                  batches={effectiveBatchCollection.batches}
                  activeFilter={effectiveBatchCollection.activeFilter}
                  combinedCount={
                    effectiveBatchCollection.combinedTotalCount ||
                    effectiveBatchCollection.combinedSceneCount ||
                    effectiveScenes.length
                  }
                  sourceNames={sourceNames}
                  batchLabelsById={batchLabelsById}
                  onSelectFilter={handleSelectDatasetFilter}
                  defaultBatchId={effectiveActiveBatchId}
                  resolveBatchIdForScene={resolveBatchIdForScene}
                  rowStates={effectiveRowStates}
                  tasksById={tasksById}
                  sessionTasks={agentTasks.filter((tk) =>
                    agentCreatedTaskIds(events).includes(tk.task_id)
                  )}
                  onTaskAction={onTaskAction}
                  onOpenDownloadCenter={onOpenDownloadCenter}
                  selectedSceneId={selectedSceneId}
                  locateRequest={locateRequest}
                  onSelectScene={onSelectScene}
                  onHoverSceneChange={setHoveredSceneId}
                  checkedSceneIds={checkedSceneIds}
                  onToggleCheckScene={onToggleCheckScene}
                  onToggleCheckAll={onToggleCheckAll}
                  onRowAction={onRowAction}
                  isPreviewPinnedFor={(id) => mapPreviewEnabled && pinnedPreviewIds.has(id)}
                  onTogglePinPreview={(sc) => {
                    togglePinPreviewScene(sc);
                    setMapPreviewEnabled(true);
                  }}
                  onPreviewScene={(sc) => {
                    togglePinPreviewScene(sc);
                    setMapPreviewEnabled(true);
                  }}
                  creatingItemIds={creatingItemIds}
                  onDownloadChecked={onDownloadChecked}
                  downloadBusy={downloadBusy}
                  onOpenInMapWorkbench={
                    onOpenInMapWorkbench
                      ? () =>
                          void onOpenInMapWorkbench(
                            effectiveActiveResourceId,
                            effectiveActiveBatchId
                          )
                      : undefined
                  }
                  grouping={agentGrouping}
                  batchViewKey={agentGroupingBatchId}
                  sortState={agentResultsSortState}
                  onSortStateChange={setAgentResultsSortState}
                />
              )}
            </div>
          )}

          {panelTab === "task" && (
            <div className="flex flex-col flex-1 min-h-0 w-full overflow-hidden rounded-lg bg-sp-card border border-sp-line">
              {effectiveBatchCollection.batches.length > 0 && (
                <div
                  data-testid="agent-task-datasets-summary"
                  className="shrink-0 border-b border-sp-divider bg-sp-surface p-3 space-y-2"
                >
                  <div className="flex items-center justify-between text-xs">
                    <span className="font-medium text-sp-text">
                      {t("agent.multiBatch.sessionDeliverablesTitle", {
                        count: effectiveBatchCollection.batches.length,
                      })}
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setPanelTab("map");
                        setDockMode("split");
                      }}
                      className="text-xs text-sp-text-secondary hover:text-sp-text underline underline-offset-2 cursor-pointer"
                    >
                      {t("agent.workbench.viewMapAndListSplit")}
                    </button>
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {effectiveBatchCollection.batches.map((b) => {
                      const label = resolveAgentBatchShortName(
                        b,
                        sourceNames,
                        batchLabelsById
                      );
                      const count = Math.max(b.totalCount, b.scenes.length);
                      return (
                        <button
                          key={b.batchId}
                          type="button"
                          onClick={() => {
                            handleSelectDatasetFilter(b.batchId);
                            setPanelTab("map");
                            setDockMode("split");
                          }}
                          className="inline-flex items-center gap-1.5 rounded-full border border-sp-line bg-sp-surface-muted px-2.5 py-1 text-xs text-sp-text hover:bg-sp-hover cursor-pointer tabular-nums"
                        >
                          <span className="font-medium">{label}</span>
                          <span className="text-sp-text-muted">
                            {t("agent.workbench.scenesShortCount", { count })}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
              <AgentWorkPanel
                work={sessionWork}
                tasks={agentTasks}
                onOpenTask={onOpenDownloadCenter ? (taskId) => onOpenDownloadCenter(taskId) : undefined}
              />
            </div>
          )}

          {panelTab === "files" && (
            <div className="flex h-full min-h-0 flex-col">
              <div className="min-h-0 flex-1 overflow-hidden flex flex-col">
                <ArtifactFilesPanel
                  files={sessionExportedFiles}
                  selectedPath={filesPanelSelectedPath}
                  onSelectPath={setFilesPanelSelectedPath}
                  workspaceId={activeWorkspaceV2Id}
                  workspaceRootDir={activeWorkspaceRootDir}
                  sessionId={activeSessionId}
                  scripts={sessionScripts}
                  selectedScriptId={filesPanelSelectedScriptId}
                  onSelectScriptId={setFilesPanelSelectedScriptId}
                  inlineScriptOverride={inlineCodeRunnerScript}
                  onNavigateToMap={(bounds) =>
                    void handleFocusScenesOnMap({
                      preferGeeLayerZoom: true,
                      bbox: bounds
                        ? {
                            west: bounds[0],
                            south: bounds[1],
                            east: bounds[2],
                            north: bounds[3],
                            crs: "EPSG:4326",
                          }
                        : undefined,
                    })
                  }
                  onArtifactUpdated={(art, ev) =>
                    handleCodeRunnerArtifactUpdated(art, ev, activeWorkspaceV2Id ?? "__inline__", activeWorkspaceRootDir)
                  }
                  onScriptRegistered={(art) => {
                    setSessionScripts((prev) => [
                      art,
                      ...prev.filter((s) => s.script_id !== art.script_id),
                    ]);
                  }}
                  onScriptVersionChanged={(scriptId, ver) => {
                    setSessionScripts((prev) =>
                      prev.map((s) => (s.script_id === scriptId ? { ...s, current_version: ver } : s))
                    );
                  }}
                  onSendErrorToAgent={(ctx: CodeRunnerFixContext) => {
                    const prompt = formatCodeRunnerFixPrompt(ctx);
                    if (
                      (!activeRunId || activeRunParkedForConfirm || activeRunParkedForQuestion) &&
                      !isSteering &&
                      !channelReadiness.disabled
                    ) {
                      void handleSendText(prompt);
                    } else {
                      setInputText(prompt);
                    }
                  }}
                />
              </div>
              <GeoComputeLineagePanel
                key={lineageRefreshNonce}
                workspaceId={activeWorkspaceV2Id}
                onOpenLineageDrawer={(wsId, runId) =>
                  setLineageDrawerState({ open: true, workspaceId: wsId, runId: runId ?? null })
                }
              />
            </div>
          )}

          {auxPaneTabs.length > 0 && (
            <div
              className={cn(
                "flex-1 min-h-0 flex-col overflow-hidden pt-14",
                isAuxPanelTab(panelTab) ? "flex" : "hidden"
              )}
            >
              <McpAuxPaneHost
                tabs={auxPaneTabs}
                activeTabId={isAuxPanelTab(panelTab) ? panelTab : null}
                visible={isAuxPanelTab(panelTab)}
                sessionId={activeSessionId}
                onCloseTab={handleCloseAuxPane}
                onSendMessage={handleMcpAppSendMessage}
              />
            </div>
          )}
        </div>
      </aside>
    );
  };

  return (
    <div className="relative flex h-full w-full overflow-hidden bg-sp-surface">
      {/* 主体区（无左侧会话栏，会话历史移至主导航「历史」页） */}
      <div className="flex flex-1 min-w-0 h-full flex-col overflow-hidden">
        {/* 全局通知横幅 (演示模式 / 错误) */}
        {demoNotice && (
          <div className="flex items-center justify-between px-3 py-1.5 bg-sp-hover border-b border-sp-line text-xs text-sp-accent-strong z-30 shrink-0">
            <span>{demoNotice}</span>
            <button
              type="button"
              aria-label={t("agent.workbench.closeNotice")}
              title={t("agent.workbench.closeNotice")}
              onClick={() => setDemoNotice(null)}
              className="p-1 hover:opacity-75 cursor-pointer"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        )}
        {actionError && (
          <div className="flex items-center justify-between gap-3 px-3 py-1.5 bg-sp-danger-bg border-b border-sp-line text-xs text-sp-danger-text z-30 shrink-0">
            <span className="min-w-0">{actionError}</span>
            <div className="flex shrink-0 items-center gap-2">
              {actionErrorNeedsSignIn && (
                <button
                  type="button"
                  data-testid="agent-action-error-sign-in"
                  onClick={() => {
                    window.dispatchEvent(new window.CustomEvent("eostage:open-eostage-login"));
                  }}
                  className="whitespace-nowrap font-medium hover:underline cursor-pointer"
                >
                  {t("settings.channels.signInOfficial")}
                </button>
              )}
              <button
                type="button"
                aria-label={t("agent.workbench.closeError")}
                title={t("agent.workbench.closeError")}
                onClick={() => {
                  setActionError(null);
                  setActionErrorNeedsSignIn(false);
                }}
                className="p-1 hover:opacity-75 cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>
        )}


        {/* 主体分栏：对话区与右侧面板 (.agent-split) */}
        <div
          ref={splitContainerRef}
          className={cn(
            "agent-split relative flex-1 min-h-0 w-full overflow-hidden",
            isDraggingSeparator && "select-none"
          )}
          style={
            isPanelOpen && panelMode === "docked" && effectivePanelWidth !== null
              ? {
                  display: "grid",
                  gridTemplateColumns: "minmax(0, 1fr) auto auto",
                  gridTemplateRows: "minmax(0, 1fr)",
                }
              : {
                  display: "grid",
                  gridTemplateColumns: "minmax(0, 1fr)",
                  gridTemplateRows: "minmax(0, 1fr)",
                }
          }
        >
          {!activeSessionId ? (
            <div
              ref={agentDropContainerRef}
              className="agent-empty relative flex h-full w-full items-center justify-center p-6 overflow-auto bg-sp-surface"
            >
              <div className="hero flex w-full max-w-[660px] flex-col gap-3.5 -mt-4">
                {/* EOStage Hero Row: EOStage Wordmark on left, Real Map-Split Segmented Pill on right */}
                <div className="flex min-h-7 items-center justify-between gap-2 pl-1.5 pr-1">
                  <div className="flex items-center gap-2.5">
                    <svg
                      aria-hidden="true"
                      style={{ height: 28, width: 32 }}
                      xmlns="http://www.w3.org/2000/svg"
                      viewBox="-1 1 117 98"
                      fill="currentColor"
                      className="text-[#141413] dark:text-[#f4f4f5] shrink-0"
                    >
                      <path d="M59 5 C28.5 32.5, 10.5 70, 18.2 84.8 C25.2 96.8, 54.5 82, 77.8 51.2 L74.4 47.8 C53.2 75.2, 27.2 87.2, 22.5 79 C17.5 70, 33 34, 59 5 Z" />
                      <path d="M75 4 C76.4 30, 84.5 46.8, 114 50 C84.5 53.2, 76.4 70, 75 96 C73.6 70, 69.2 54.5, 63 50 C69.2 45.5, 73.6 30, 75 4 Z" />
                      <polygon points="41.00,20.00 52.06,18.90 75,18.90 75,21.10 52.06,21.10" />
                      <polygon points="50.00,26.00 58.50,24.95 75,24.95 75,27.05 58.50,27.05" />
                      <polygon points="58.00,32.00 63.78,31.00 75,31.00 75,33.00 63.78,33.00" />
                      <polygon points="45.00,38.00 55.20,36.85 75,36.85 75,39.15 55.20,39.15" />
                      <polygon points="23.00,44.00 35.79,42.70 75,42.70 75,45.30 35.79,45.30" />
                      <polygon points="1.00,50.00 15.90,48.40 75,48.40 75,51.60 15.90,51.60" />
                      <polygon points="23.00,56.00 35.79,54.70 75,54.70 75,57.30 35.79,57.30" />
                      <polygon points="45.00,62.00 55.20,60.85 75,60.85 75,63.15 55.20,63.15" />
                      <polygon points="58.00,68.00 63.78,67.00 75,67.00 75,69.00 63.78,69.00" />
                      <polygon points="50.00,74.00 58.50,72.95 75,72.95 75,75.05 58.50,75.05" />
                      <polygon points="41.00,80.00 52.06,78.90 75,78.90 75,81.10 52.06,81.10" />
                    </svg>
                    <span className="text-[22px] font-bold tracking-[-0.03em] text-[#18181b] dark:text-[#f4f4f5]">
                      EOStage
                    </span>
                  </div>
                </div>

                <div className="w-full flex flex-col gap-2" data-testid="agent-home-composer-shell">
                  {!isFixtureMode && isRealDesktop && (Boolean(selectedAcpAdapter) || acpHistoryItems.length > 0) && (
                    <AcpSessionControlsBar
                      showHistoryTrigger={Boolean(selectedAcpAdapter) || acpHistoryItems.length > 0}
                      availableModels={acpModels.availableModels}
                      currentModelId={acpModels.currentModelId}
                      switchingModel={acpModels.switching}
                      onSelectModel={handleAcpSetModel}
                      historyItems={acpHistoryItems}
                      historyLoading={acpHistoryLoading}
                      resumingHistoryId={acpResumingHistoryId}
                      deletingHistoryId={acpDeletingHistoryId}
                      onRefreshHistory={() => void refreshAcpHistory()}
                      onResumeHistory={handleAcpResumeHistory}
                      onDeleteHistory={handleAcpDeleteHistory}
                      readOnlyNotice={acpReadOnlyNotice}
                      onStartNewAcpSession={handleAcpStartNewFromReadOnly}
                    />
                  )}
                  <AgentComposer
                    eyebrow={
                      pendingWorkbenchHandoff && workbenchHandoffLabel ? (
                        <AgentComposerEyebrow
                          hasBoundAoi={Boolean(workbenchAoi)}
                          aoiLabel={aoiLabel}
                          onOpenMap={() => openSplitPanel("map")}
                          onSelectAdminRegion={onLocateAdminBoundary}
                          onClearAoi={onClearLayers}
                          sourceLabel={pendingWorkbenchHandoff.sourceLabel}
                          scenesCount={composerTotalScenesCount}
                          checkedCount={checkedSceneIds.size}
                          onOpenResults={() => openSplitPanel("results")}
                          activeTaskCount={sessionTaskProgress.activeTaskCount}
                          completedTaskCount={sessionTaskProgress.completedTaskCount}
                          onOpenTasks={() => openSplitPanel("task")}
                          queuedMessages={queuedMessages}
                          isSteering={isSteering}
                          onSteerQueued={handleSteerQueued}
                          onEditQueued={handleEditQueued}
                          onRemoveQueued={handleRemoveQueued}
                          workbenchHandoff={{
                            label: workbenchHandoffLabel,
                            onDismiss: () => {
                              setAttachmentError(null);
                              if (onCancelWorkbenchHandoff) {
                                onCancelWorkbenchHandoff(pendingWorkbenchHandoff.id);
                              } else {
                                onDismissWorkbenchHandoff?.(pendingWorkbenchHandoff.id);
                              }
                            },
                            onOpenMap: () => openSplitPanel("map"),
                          }}
                        />
                      ) : (
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2 min-w-0">
                          <span
                            className={cn(
                              "h-2 w-2 shrink-0 rounded-full",
                              !channelReadiness.ready
                                ? "bg-sp-status-warning"
                                : workbenchAoi
                                  ? "bg-sp-status-success"
                                  : "bg-sp-text-muted"
                            )}
                          />
                          {!channelReadiness.ready ? (
                            <span
                              data-testid="agent-unconfigured-eyebrow-hint"
                              className="truncate text-sp-text-secondary"
                            >
                              {t("agent.composer.unconfiguredModelShort")}
                            </span>
                          ) : (
                            <span className="truncate text-sp-text-secondary">
                              {workbenchAoi
                                ? t("agent.composer.aoiBoundEyebrow", { aoi: aoiLabel || t("agent.composer.aoiCustomFallback") })
                                : t("agent.composer.aoiGlobalEyebrow")}
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-2.5 shrink-0 whitespace-nowrap">
                          <button
                            type="button"
                            data-testid="eyebrow-admin-region-btn"
                            onClick={() => onLocateAdminBoundary?.()}
                            className="font-medium text-sp-accent hover:underline cursor-pointer"
                          >
                            {t("agent.composer.regionLink")}
                          </button>
                          <span className="text-sp-line">·</span>
                          <button
                            type="button"
                            onClick={() => onOpenSettings?.("models")}
                            className="font-medium text-sp-accent hover:underline cursor-pointer"
                          >
                            {!channelReadiness.ready ? t("agent.composer.configureModel") : t("agent.composer.modelsAndCredentials")}
                          </button>
                        </div>
                      </div>
                      )
                    }
                    value={inputText}
                    onInputChange={setInputText}
                    onSubmit={handleSendMessage}
                    busy={Boolean(activeRunId)}
                    isRunning={Boolean(activeRunId)}
                    onStop={handleCancelRun}
                    attachments={composerAttachments}
                    sessionHasImages={sessionHasImages}
                    onAddAttachments={handleAddComposerAttachments}
                    onRemoveAttachment={handleRemoveComposerAttachment}
                    onLoadGisAttachmentToMap={handleLoadGisAttachmentToMap}
                    nativeDragOver={agentNativeDragOver}
                    attachmentError={attachmentError}
                    hasWorkbenchHandoff={Boolean(pendingWorkbenchHandoff)}
                    manualWorkbenchHandoff={manualWorkbenchHandoffAvailability}
                    onPullFromManualWorkbench={onPullFromManualWorkbench}
                    channelReadiness={effectiveChannelReadiness}
                    readOnlyBlockedReason={activeReadOnlyBlockedReason}
                    channels={channels}
                    sessionId={activeSessionId || null}
                    modelStale={modelStale}
                    onModelChange={handleModelSelectionChange}
                    acpAdapters={acpAdapters}
                    selectedAcpAdapter={selectedAcpAdapter}
                    onAcpAdapterSelect={handleAcpAdapterSelect}
                    onChannelGoSettings={() => onOpenSettings?.("models")}
                    onOpenPerfSettings={() => onOpenSettings?.("performance_usage")}
                    contextRuns={calibratedContextRuns}
                    contextEvents={events}
                    permissionView={displayedPermissionViewValue}
                    permissionStatus={permissionStatus}
                    permissionPending={pendingSessionMode !== null}
                    onPermissionSelect={handlePermissionSelect}
                    onPermissionSetGlobal={handlePermissionSetGlobal}
                    onPermissionClearSession={handlePermissionClearSession}
                    onDrawRect={handleDrawRectAction}
                    onOpenAdminRegion={onLocateAdminBoundary}
                    onVectorFile={(file) => { void handleVectorFile([file]); }}
                    onVectorFiles={(files) => { void handleVectorFile(files); }}
                    onPickVectorFiles={handlePickVectorFiles}
                    vectorBusy={vectorBusy}
                    vectorError={vectorError}
                    placeholder={t("agent.composer.defaultPlaceholder")}
                  />
                </div>

                {/* EOStage 典型遥感任务快捷建议（低噪 1px 细线胶囊卡片 2×2 网格） */}
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 pt-1">
                  {[
                    {
                      tag: t("agent.homeStarters.sarTag"),
                      title: t("agent.homeStarters.sarTitle"),
                      prompt: t("agent.homeStarters.sarPrompt"),
                    },
                    {
                      tag: t("agent.homeStarters.opticalTag"),
                      title: t("agent.homeStarters.opticalTitle"),
                      prompt: t("agent.homeStarters.opticalPrompt"),
                    },
                    {
                      tag: t("agent.homeStarters.demTag"),
                      title: t("agent.homeStarters.demTitle"),
                      prompt: t("agent.homeStarters.demPrompt"),
                    },
                    {
                      tag: t("agent.homeStarters.insarTag"),
                      title: t("agent.homeStarters.insarTitle"),
                      prompt: t("agent.homeStarters.insarPrompt"),
                    },
                  ].map((starter) => (
                    <button
                      key={starter.tag}
                      type="button"
                      onClick={() => setInputText(starter.prompt)}
                      className="group flex flex-col justify-between gap-1.5 rounded-[10px] border border-[#e4e4e7] bg-[#fafafa]/80 p-3 text-left transition-colors hover:border-[#d4d4d8] hover:bg-[#f4f4f5] cursor-pointer dark:border-[#27272a] dark:bg-[#1e1e22]/70 dark:hover:border-[#3f3f46] dark:hover:bg-[#27272a]"
                    >
                      <div className="flex min-w-0 items-center justify-between gap-1.5">
                        <span className="min-w-0 truncate rounded-[4px] border border-[#e4e4e7] bg-white px-1.5 py-0.5 font-mono text-xs font-medium text-[#52525b] dark:border-[#323238] dark:bg-[#18181b] dark:text-[#a1a1aa]">
                          {starter.tag}
                        </span>
                        <span className="shrink-0 text-xs text-[#a1a1aa] transition-transform group-hover:translate-x-0.5 group-hover:text-[#18181b] dark:group-hover:text-white">
                          →
                        </span>
                      </div>
                      <span className="text-[12.5px] font-medium text-[#18181b] dark:text-[#f4f4f5] line-clamp-1">
                        {starter.title}
                      </span>
                      <span className="text-xs leading-snug text-[#71717a] dark:text-[#a1a1aa] line-clamp-2">
                        {starter.prompt}
                      </span>
                    </button>
                  ))}
                </div>
              </div>

              {/* Bottom-Right Readiness Callout Card: ONLY shown when core data accounts are missing */}
              {!suppressReadinessCallout &&
                showOnboardingCallout &&
                credentialStatusLoaded &&
                channelReadiness.ready &&
                missingDataAccounts.length > 0 && (
                  <div
                    data-testid="onboarding-readiness-callout"
                    className="fixed right-5 bottom-5 z-30 w-[348px] rounded-[12px] border border-sp-line bg-sp-surface p-4 text-sp-text shadow-modal"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-sp-status-success text-xs font-bold text-white">
                          E
                        </span>
                        <span className="text-[13px] font-semibold leading-tight text-sp-text">
                          {t("agent.workbench.missingAccountsTitle")}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => dismissOnboardingCallout(dontNotifyAgain)}
                        aria-label={t("agent.workbench.closeNotice")}
                        className="rounded p-0.5 text-sp-text-muted transition-colors hover:text-sp-text cursor-pointer"
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    </div>

                    <p className="mt-1.5 pl-6 text-[12px] leading-snug text-sp-text-secondary">
                      {t("agent.workbench.missingAccountsBody", {
                        accounts: missingDataAccounts.join(t("agent.workbench.accountListSep")),
                      })}
                    </p>

                    <div className="mt-3.5 flex items-center justify-between pl-6">
                      <label className="flex cursor-pointer items-center gap-2 text-[12px] text-sp-text-secondary hover:text-sp-text">
                        <input
                          type="checkbox"
                          checked={dontNotifyAgain}
                          onChange={(e) => setDontNotifyAgain(e.target.checked)}
                          className="h-3.5 w-3.5 rounded-[3px] border border-sp-line bg-transparent accent-[#2563eb]"
                        />
                        <span>{t("agent.workbench.dontNotifyAgain")}</span>
                          </label>

                          <button
                            type="button"
                            onClick={() => {
                              dismissOnboardingCallout(dontNotifyAgain);
                              onOpenSettings?.("auth");
                            }}
                            className="rounded-[6px] bg-sp-accent-fill px-3 py-1 text-[12px] font-medium text-sp-accent-ink transition-colors hover:opacity-90 cursor-pointer"
                          >
                            {t("agent.workbench.addAccountsBtn")}
                          </button>
                        </div>
                    </div>
                  )}
            </div>
          ) : (
            <section
              ref={agentDropContainerRef}
              className="chat flex flex-1 flex-col h-full bg-sp-surface min-w-0 border-r border-sp-line overflow-hidden select-text"
            >
              {/* 消息区域包装容器 (flex flex-col flex-1 min-h-0 relative) */}
              <div className="relative flex flex-1 flex-col min-h-0">
                <AgentTaskProgressCard
                  classifiedItems={classifiedItems}
                  activeRunId={activeRunId}
                  compactWhenSplit={isPanelOpen}
                  layoutSlot="top-bar"
                  hideWhenPlanCardInline
                />
                {/* 消息滚动流 */}
                <div
                  ref={scrollContainerRef}
                  onScroll={handleScroll}
                  onWheel={handleScrollWheel}
                  onTouchMove={handleScrollTouchMove}
                  className="cds-scroll-fade-y flex-1 min-h-0 overflow-y-auto sp-scroll-gutter"
                >
                <div className="w-full max-w-[760px] mx-auto pl-6 pr-8 pt-6 pb-16 flex flex-col gap-4">
                  {!isRealDesktop && !isFixtureMode ? (
                    <StatusStateCard
                      variant="not_connected"
                      title={t("agent.workbench.desktopTitle")}
                      description={t("agent.workbench.desktopDescription")}
                      className="h-full"
                    />
                  ) : classifiedItems.length === 0 && !runs.some((r) => r.status === "failed") ? (
                    loadingSessionHistory ? (
                      <div
                        data-testid="agent-history-skeleton-slot"
                        className="min-h-[240px] w-full py-2"
                      >
                        {showSessionHistorySkeleton ? <AgentMessagesSkeleton /> : null}
                      </div>
                    ) : (
                      <div className="flex min-h-64 items-center justify-center">
                        <EmptyState
                          kind="first-use"
                          size="page"
                          visual={
                            !channelReadiness.ready ? (
                              <EmptyStateWireframe variant="channel-setup" showAccentAction />
                            ) : (
                              <EmptyStateIcon name="layers" size={48} />
                            )
                          }
                          title={
                            !channelReadiness.ready
                              ? t("agent.workbench.noModelConnectedTitle")
                              : t("agent.workbench.startTitle")
                          }
                          description={
                            !channelReadiness.ready
                              ? t("agent.workbench.noModelConnectedDesc")
                              : t("agent.workbench.startSlashDesc")
                          }
                          primaryAction={
                            !channelReadiness.ready && onOpenSettings
                              ? {
                                  label: t("agent.composer.configureModel"),
                                  onClick: () => onOpenSettings("models"),
                                }
                              : undefined
                          }
                        />
                      </div>
                    )
                  ) : (
                    <>
                      {(() => {
                      const renderStreamItemNode = (idx: number): React.ReactNode => {
                      const item = classifiedItems[idx];
                      if (!item || turnProcessMeta.suppressedDuplicateTerminalIndices.has(idx)) {
                        return null;
                      }
                      const foldMeta = turnProcessMeta.byItemIdx.get(idx);
                      switch (item.kind) {
                        case "message": {
                          const isUser = item.role === "user";
                          const selectedFinalReplyIdx = turnProcessMeta.finalReplyIdxByItemIdx.get(idx);
                          const isFinalReply =
                            selectedFinalReplyIdx === idx ||
                            (selectedFinalReplyIdx === undefined &&
                              lastTerminalIdxByRunId.get(item.run_id) === idx);
                          // 是否为同一回合中、后续仍有最终回答/结论的中间助手回复。
                          // 用于 (a) 「仅最终回答」折叠隐藏判定，及 (b) 「全部回复」模式下不给中间回复重复挂操作栏。
                          let hasLaterAssistantReplyInTurn = false;
                          if (!isUser && !foldMeta) {
                            let isWorkStepsCollapsed = stepDetailMode === "concise";
                            for (let nextIdx = idx + 1; nextIdx < classifiedItems.length; nextIdx++) {
                              const nextItem = classifiedItems[nextIdx];
                              if (nextItem.kind === "message" && nextItem.role === "user") {
                                break;
                              }
                              if (
                                nextItem.kind === "conclusion" ||
                                (nextItem.kind === "message" && nextItem.role === "assistant")
                              ) {
                                hasLaterAssistantReplyInTurn = true;
                              }
                              if (nextItem.kind === "tool_group") {
                                const nextGroupKey = `tool-grp-${nextItem.seq}-${nextIdx}`;
                                const hasSubUser = classifiedItems
                                  .slice(nextIdx + 1)
                                  .some((it) => it.kind === "message" && it.role === "user");
                                const nextDefaultExpanded = shouldExpandToolGroupByDefault({
                                  stepDetailMode,
                                  collapseTiming,
                                  itemStatus: nextItem.status,
                                  hasSubsequentUserInput: hasSubUser,
                                });
                                const nextExpanded =
                                  expandedGroups[nextGroupKey] !== undefined
                                    ? expandedGroups[nextGroupKey]
                                    : nextDefaultExpanded;
                                if (nextExpanded) {
                                  isWorkStepsCollapsed = false;
                                }
                              }
                            }
                            if (
                              shouldHideIntermediateReply({
                                stepDetailMode,
                                foldedReplies,
                                isWorkStepsCollapsed,
                                hasLaterAssistantReplyInTurn,
                              })
                            ) {
                              return null;
                            }
                          }
                          const rawContextAttachments =
                            isUser && item.context && typeof item.context === "object"
                              ? (item.context as Record<string, unknown>).attachments
                              : null;
                          const msgAttachments: WireAgentAttachment[] = Array.isArray(
                            rawContextAttachments
                          )
                            ? (rawContextAttachments as WireAgentAttachment[])
                            : [];
                          return isUser ? (
                            <div
                              key={idx}
                              id={`eo-stream-item-${idx}`}
                              className="group flex flex-col items-end gap-1.5 w-full select-text"
                            >
                              <div
                                data-testid="eo-user-bubble"
                                className="eo-user-bubble cds-user-bubble max-w-[min(80%,506px)] px-3.5 py-2 text-sm leading-[1.6] text-sp-text break-words select-text"
                              >
                                {msgAttachments.length > 0 && (
                                  <div
                                    data-testid="user-message-attachments"
                                    className="mb-1.5 flex flex-wrap items-center gap-1.5"
                                  >
                                    {(() => {
                                      const resolveAttImage = (att: WireAgentAttachment, idxInMsg: number): string | null => {
                                        if (att.kind !== "image") return null;
                                        if (typeof att.data_base64 === "string" && att.data_base64) {
                                          return att.data_base64.startsWith("data:")
                                            ? att.data_base64
                                            : `data:${att.mime_type || "image/png"};base64,${att.data_base64}`;
                                        }
                                        if (activeSessionId && att.attachment_id) {
                                          const cached = loadedAttachmentsByKey[`${activeSessionId}:${att.attachment_id}`];
                                          if (cached && cached !== "failed") return cached;
                                        }
                                        if (item.run_id) {
                                          const fallback = sentImageFallbackByRunRef.current.get(`${item.run_id}:${idxInMsg}`);
                                          if (fallback) return fallback;
                                        }
                                        return null;
                                      };
                                      const bubbleImages: LightboxImageItem[] = [];
                                      const attIdxToLightboxIdx = new Map<number, number>();
                                      msgAttachments.forEach((attItem, idxInMsg) => {
                                        const src = resolveAttImage(attItem, idxInMsg);
                                        if (src) {
                                          attIdxToLightboxIdx.set(idxInMsg, bubbleImages.length);
                                          bubbleImages.push({ src, alt: attItem.name, name: attItem.name });
                                        }
                                      });

                                      return msgAttachments.map((att, attIdx) => {
                                        const imgSrc = resolveAttImage(att, attIdx);
                                        const cacheStatus =
                                          activeSessionId && att.attachment_id
                                            ? loadedAttachmentsByKey[`${activeSessionId}:${att.attachment_id}`]
                                            : undefined;
                                        const isImageLoading =
                                          !imgSrc &&
                                          att.kind === "image" &&
                                          Boolean(att.attachment_id) &&
                                          cacheStatus !== "failed" &&
                                          Boolean(bridge?.agent?.readSessionAttachment);
                                        const bubbleImgIdx = attIdxToLightboxIdx.get(attIdx) ?? 0;
                                        if (imgSrc) {
                                          return (
                                            <button
                                              key={`${att.name}-${attIdx}`}
                                              type="button"
                                              data-testid={`user-msg-image-preview-${attIdx}`}
                                              aria-label={`预览 ${att.name}`}
                                              onClick={() =>
                                                setMessageLightbox({
                                                  images: bubbleImages,
                                                  initialIndex: bubbleImgIdx,
                                                })
                                              }
                                              className="block rounded-[7px] overflow-hidden border border-sp-line cursor-zoom-in bg-transparent p-0"
                                            >
                                              <img
                                                src={imgSrc}
                                                alt={att.name}
                                                title={att.name}
                                                className="h-14 w-14 object-cover"
                                              />
                                            </button>
                                          );
                                        }
                                        if (isImageLoading) {
                                          return (
                                            <span
                                              key={`${att.name}-${attIdx}`}
                                              data-testid={`user-msg-image-loading-${attIdx}`}
                                              aria-label={`正在加载 ${att.name}`}
                                              className="inline-block h-14 w-14 rounded-[7px] border border-sp-line bg-sp-hover animate-pulse"
                                            />
                                          );
                                        }
                                        return (
                                          <span
                                            key={`${att.name}-${attIdx}`}
                                            className="inline-flex items-center gap-1 rounded-[6px] border border-sp-line bg-sp-surface/80 px-2 py-0.5 text-xs text-sp-text-secondary"
                                          >
                                            <FileText className="h-3 w-3 shrink-0" />
                                            <span className="max-w-[160px] truncate">{att.name}</span>
                                            {typeof att.size_bytes === "number" && att.size_bytes > 0 && (
                                              <span className="text-xs text-sp-text-muted">
                                                {formatAttachmentSize(att.size_bytes)}
                                              </span>
                                            )}
                                          </span>
                                        );
                                      });
                                    })()}
                                  </div>
                                )}
                                {item.text && <ChatTokenizedText text={item.text} />}
                              </div>
                              <AgentMessageActionBar
                                role="user"
                                content={item.text}
                                turnIndex={idx}
                                runId={item.run_id}
                                isRunning={Boolean(activeRunId)}
                                onRevertTurn={
                                  isSyntheticAcpUiSessionId(activeSessionId)
                                    ? undefined
                                    : () =>
                                        setRevertTarget({
                                          beforeSeq: item.seq,
                                          originalText: item.text,
                                          attachments: msgAttachments,
                                        })
                                }
                              />
                            </div>
                          ) : foldMeta ? (
                            <div
                              key={idx}
                              id={`eo-stream-item-${idx}`}
                              data-testid="agent-intermediate-reply"
                              className="w-full px-1.5 py-0.5 text-xs leading-[1.65] text-sp-text-secondary break-words select-text flex flex-col gap-1"
                            >
                              {item.thinking_text &&
                                !standaloneThinkingTextsByRunId
                                  .get(item.run_id)
                                  ?.has(normalizeInlineReasoning(item.thinking_text)) && (
                                  <AgentThinkingCard
                                    status="done"
                                    thinkingText={item.thinking_text}
                                    durationMs={item.thinking_ms ?? null}
                                    outerActive={foldMeta.isActive}
                                    maxDurationMs={
                                      !foldMeta.isActive && foldMeta.durationMs > 0
                                        ? foldMeta.durationMs
                                        : undefined
                                    }
                                    outerWorkClock={
                                      foldMeta.startedAtMs &&
                                      (foldMeta.isActive ||
                                        foldMeta.isPaused ||
                                        foldMeta.isCancelling)
                                        ? {
                                            startedAtMs: foldMeta.startedAtMs,
                                            pausedAccumMs: foldMeta.pausedAccumMs,
                                            pauseStartedAtMs: foldMeta.pauseStartedAtMs,
                                            frozenAtMs: foldMeta.frozenAtMs,
                                          }
                                        : undefined
                                    }
                                    stepDetailMode={stepDetailMode}
                                    embeddedInTurn
                                  />
                                )}
                              <AgentMarkdownRenderer content={item.text} />
                            </div>
                          ) : (
                            <MemoizedAssistantTurnRow
                              key={idx}
                              idx={idx}
                              text={item.text}
                              runId={item.run_id}
                              thinkingText={item.thinking_text}
                              showThinkingCard={
                                !turnProcessMeta.turnHasProcessBlockByItemIdx.has(idx)
                              }
                              thinkingDurationMs={
                                item.thinking_ms ??
                                (lastTerminalIdxByRunId.get(item.run_id) === idx
                                  ? (turnDurationMsByRun.get(item.run_id) ?? null)
                                  : null)
                              }
                              showElapsedWithoutText={
                                lastTerminalIdxByRunId.get(item.run_id) === idx &&
                                !runsWithStandaloneThinkingCard.has(item.run_id)
                              }
                              exportedFiles={
                                exportedFilesByReplyIndex.get(idx) ?? EMPTY_EXPORTED_FILES
                              }
                              onPreviewArtifact={handlePreviewArtifact}
                              isFinalReply={isFinalReply}
                              isRunning={activeRunId === item.run_id}
                              onRetryTurn={
                                isSyntheticAcpUiSessionId(activeSessionId)
                                  ? undefined
                                  : handleRetryTurn
                              }
                              onStopRun={handleCancelRun}
                              usageTotal={
                                lastTerminalIdxByRunId.get(item.run_id) === idx
                                  ? (usageTotalByRun.get(item.run_id) ?? null)
                                  : null
                              }
                            />
                          );
                        }

                        case "tool_group": {
                          const groupKey = `tool-grp-${item.seq}-${idx}`;
                          const hasSubsequentUserInput = classifiedItems
                            .slice(idx + 1)
                            .some((it) => it.kind === "message" && it.role === "user");
                          const defaultExpanded = foldMeta
                            ? true
                            : shouldExpandToolGroupByDefault({
                                stepDetailMode,
                                collapseTiming,
                                itemStatus: item.status,
                                hasSubsequentUserInput,
                              });
                          const isExpanded =
                            expandedGroups[groupKey] !== undefined
                              ? expandedGroups[groupKey]
                              : defaultExpanded;
                          const searchCard = isSearchToolGroup(item.rounds)
                            ? projectSearchCard(
                                item,
                                searchCardContext(item.run_id, classifiedItems, sourceNames)
                              )
                            : null;
                          const focusTarget = extractToolGroupFocusTarget(item, events);
                          const mcpUiCards = extractMcpUiCardsFromToolRounds(item.rounds);

                          return (
                            <div
                              key={idx}
                              id={`eo-stream-item-${idx}`}
                              className="flex flex-col gap-3 w-full"
                            >
                              <AgentToolGroupCard
                                item={item}
                                resolveToolName={resolveAgentToolDisplayName}
                                headless={Boolean(foldMeta)}
                                isExpanded={isExpanded}
                                onToggleExpand={() => toggleGroupExpand(groupKey, isExpanded)}
                                stepDetailMode={stepDetailMode}
                                collapseTiming={collapseTiming}
                                hasSubsequentUserInput={hasSubsequentUserInput}
                                onLocateOnMap={(round) =>
                                  void handleLocateToolRoundOnMap(round, focusTarget)
                                }
                                onViewOnMap={() => void handleFocusScenesOnMap(focusTarget)}
                                onOpenLineage={(wsId, runId) =>
                                  setLineageDrawerState({ open: true, workspaceId: wsId, runId })
                                }
                                onOpenGeoComputeInCodeRunner={handleOpenGeoComputeInCodeRunner}
                              />

                              {mcpUiCards.length > 0 && (
                                <div className="flex flex-col gap-2 w-full">
                                  {mcpUiCards.map((card) =>
                                    card.displayMode === "aux_pane" ? (
                                      <button
                                        key={`${card.connectorId}::${card.resourceUri}`}
                                        type="button"
                                        data-testid="mcp-app-aux-card-chip"
                                        onClick={() =>
                                          handleOpenAuxPane({
                                            connectorId: card.connectorId,
                                            resourceUri: card.resourceUri,
                                            title: card.title || card.toolName,
                                            toolName: card.toolName,
                                          })
                                        }
                                        className="flex items-center justify-between gap-2 rounded-sp-card border border-sp-line bg-sp-card px-3 py-2 text-left text-xs text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
                                      >
                                        <span className="truncate font-semibold">
                                          {card.title || card.toolName}
                                        </span>
                                        <span className="shrink-0 text-sp-accent">
                                          {t("agent.mcpApps.openInAuxPane")}
                                        </span>
                                      </button>
                                    ) : (
                                      <McpAppFrame
                                        key={`${card.connectorId}::${card.resourceUri}`}
                                        connectorId={card.connectorId}
                                        resourceUri={card.resourceUri}
                                        title={card.title}
                                        toolName={card.toolName}
                                        sessionId={activeSessionId}
                                        mode="inline"
                                        onOpenInAuxPane={handleOpenAuxPane}
                                        onSendMessage={handleMcpAppSendMessage}
                                      />
                                    )
                                  )}
                                </div>
                              )}

                              {!foldMeta && searchCard && (
                                <div
                                  className="cds-decision-card eo-concentric-neutral w-full"
                                  aria-label={t("agent.workbench.searchAria")}
                                >
                                  <div className="cds-decision-header flex items-center gap-2 px-3 py-1.5">
                                    <Search className="h-3.5 w-3.5 text-sp-text-secondary shrink-0" />
                                    <span className="text-xs font-semibold text-sp-text flex-1">
                                      {t("agent.workbench.search")}
                                    </span>
                                    {searchCard.status === "done" && (
                                      <AgentStatusBadge
                                        status="completed"
                                        label={t("agent.workbench.done")}
                                        testId="agent-search-status-badge"
                                      />
                                    )}
                                    {searchCard.status === "failed" && (
                                      <AgentStatusBadge
                                        status="failed"
                                        label={t("agent.workbench.failed")}
                                        testId="agent-search-status-badge"
                                      />
                                    )}
                                    {searchCard.status === "running" && (
                                      <AgentStatusBadge
                                        status="running"
                                        label={t("agent.workbench.running")}
                                        testId="agent-search-status-badge"
                                      />
                                    )}
                                  </div>

                                  {(searchCard.source || searchCard.conditionBadges.length > 0 || searchCard.resultCountZh) && (
                                    <div className="eo-concentric-inner p-3.5">
                                      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs items-baseline m-0">
                                        {searchCard.source && (
                                          <>
                                            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.source")}</dt>
                                            <dd className="m-0 text-sp-text font-medium">{searchCard.source}</dd>
                                          </>
                                        )}
                                        {searchCard.conditionBadges.length > 0 && (
                                          <>
                                            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.conditions")}</dt>
                                            <dd className="m-0 text-sp-text flex flex-wrap gap-1.5 items-center">
                                              {searchCard.conditionBadges.map((badge, bIdx) => (
                                                <span
                                                  key={bIdx}
                                                  className="px-2 py-0.5 rounded-[5px] bg-sp-surface-muted border border-sp-line text-xs font-medium text-sp-text"
                                                >
                                                  {badge}
                                                </span>
                                              ))}
                                            </dd>
                                          </>
                                        )}
                                        {searchCard.resultCountZh && (
                                          <>
                                            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.results")}</dt>
                                            <dd className="m-0 text-sp-text font-semibold">{searchCard.resultCountZh}</dd>
                                          </>
                                        )}
                                      </dl>
                                    </div>
                                  )}
                                </div>
                              )}
                            </div>
                          );
                        }

                        case "plan_card": {
                          const stepStatuses = projectPlanStepStatuses(
                            item.steps,
                            item.plan_id,
                            classifiedItems.slice(idx + 1)
                          );
                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full">
                              <AgentPlanCard
                                item={item}
                                sourceNames={sourceNames}
                                stepStatuses={stepStatuses}
                              />
                            </div>
                          );
                        }

                        case "confirm_card": {
                          const subsequentProgress = findTerminalProgressForPlan(
                            classifiedItems.slice(idx + 1),
                            item.plan_id
                          );

                          const taskIds = createdTaskIdsByPlan.get(item.plan_id) || [];
                          const outcome = autoCancelOutcomes[item.plan_id] || null;
                          const confirmFocus = extractConfirmFocusTarget(item);
                          const ctx = searchCardContext(item.run_id, classifiedItems, sourceNames);
                          const runSearchTool = [...classifiedItems]
                            .reverse()
                            .find(
                              (it): it is StreamToolGroupItem =>
                                it.kind === "tool_group" &&
                                it.run_id === item.run_id &&
                                isSearchToolGroup(it.rounds)
                            );
                          const extraConditionBadges = runSearchTool
                            ? projectSearchCard(runSearchTool, ctx).conditionBadges
                            : undefined;

                          const isLocalExportCard = isLocalFileExportSnapshot(item.snapshot);
                          const localExportInfo = isLocalExportCard
                            ? extractLocalFileExportMeta(item.snapshot)
                            : null;
                          const canShowMapForConfirm =
                            !isLocalExportCard ||
                            (localExportInfo?.exportKind === "export_spatial_vector" &&
                              Boolean(
                                localExportInfo?.hasGeometry ||
                                  confirmFocus.itemIds.length > 0 ||
                                  confirmFocus.batchId
                              ));

                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full">
                              <AgentConfirmCard
                                item={item}
                                sourceNames={sourceNames}
                                sourceLabel={confirmCardSource(item, classifiedItems, sourceNames)}
                                extraConditionBadges={extraConditionBadges}
                                approvedOutputDir={recallApprovedOutputDir(item.plan_id)}
                                subsequentProgress={subsequentProgress}
                                createdTaskIds={taskIds}
                                suppressedTaskIds={taskCardLedger.suppressedTaskIdsByConfirmIdx.get(idx)}
                                agentTasks={agentTasks}
                                onTaskAction={onTaskAction}
                                autoCancelOutcome={outcome}
                                defaultDownloadDir={defaultDownloadDir}
                                onPickDirectory={isFixtureMode ? undefined : pickDirectoryForCard}
                                onApprove={(planId, snapshot, outputDir, _includePreciseOrbit, opts) =>
                                  handleApprovePlan(planId, snapshot, outputDir, opts)
                                }
                                onReject={(planId) => handleRejectPlan(planId)}
                                onRegeneratePlan={handleRegeneratePlan}
                                regenerateDisabled={regenerateBlocked}
                                onViewOnMap={
                                  canShowMapForConfirm
                                    ? () => void handleFocusScenesOnMap(confirmFocus)
                                    : undefined
                                }
                                onCancelAuto={(runId, createdIds) =>
                                  handleCancelAuto(item.plan_id, runId, createdIds)
                                }
                              />
                            </div>
                          );
                        }

                        case "progress_card": {
                          if (allConfirmPlanIds.has(item.plan_id) || allPlanCardIds.has(item.plan_id)) {
                            return null;
                          }
                          const text = progressStatusLineZh(item);
                          return (
                            <div key={idx} className="text-xs text-sp-text-muted py-1">
                              {text}
                            </div>
                          );
                        }

                        case "conclusion": {
                          const isLastTerminalForRun = lastTerminalIdxByRunId.get(item.run_id) === idx;
                          const isSelectedFinalReply = turnProcessMeta.finalReplyIdxByItemIdx.has(idx)
                            ? turnProcessMeta.finalReplyIdxByItemIdx.get(idx) === idx
                            : isLastTerminalForRun;
                          const conclusionEvidence = projectEvidence(item);
                          const hasCitationEvidence =
                            conclusionEvidence.status !== "uncited" &&
                            (conclusionEvidence.refs.length > 0 || (item.claims?.length ?? 0) > 0);
                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full flex flex-col gap-2 select-text">
                              <AgentConclusionCard
                                item={item}
                                exportedFiles={exportedFilesByReplyIndex.get(idx) ?? []}
                                onPreviewArtifact={handlePreviewArtifact}
                                agentTasks={agentTasks}
                                suppressedTaskIds={taskCardLedger.suppressedTaskIdsByConclusionIdx.get(idx)}
                                isEvidenceExpanded={expandedEvidences[item.run_id] || false}
                                onToggleEvidenceExpand={toggleEvidenceExpand}
                                onTaskAction={onTaskAction}
                                showActionBar={isSelectedFinalReply || hasCitationEvidence}
                                evidenceOnly={!isSelectedFinalReply}
                                turnIndex={idx}
                                isRunning={activeRunId === item.run_id}
                                onRetryTurn={
                                  isSyntheticAcpUiSessionId(activeSessionId)
                                    ? undefined
                                    : () => handleRetryTurn(item.run_id)
                                }
                                onStopRun={() => handleCancelRun()}
                                fallbackDurationMs={turnDurationMsByRun.get(item.run_id) ?? null}
                                suppressThinkingHeader={
                                  turnProcessMeta.keepInlineThinkingIndices.has(idx)
                                    ? false
                                    : runsWithStandaloneThinkingCard.has(item.run_id) ||
                                      turnProcessMeta.suppressedConclusionIndices.has(idx) ||
                                      (!foldMeta && turnProcessMeta.turnHasProcessBlockByItemIdx.has(idx))
                                }
                                embeddedInTurn={Boolean(foldMeta)}
                                usageTotal={
                                  isLastTerminalForRun || isSelectedFinalReply
                                    ? (usageTotalByRun.get(item.run_id) ?? null)
                                    : null
                                }
                                batchLabelsById={batchLabelsById}
                                onSelectBatchRef={(bid) => void handleFocusScenesOnMap({ batchId: bid })}
                              />
                            </div>
                          );
                        }

                        case "error": {
                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full flex flex-col gap-2 select-text">
                              <AgentErrorCard
                                item={item}
                                reasoningOffRefused={runs.some(
                                  (r) => r.run_id === item.run_id && r.reasoning_off_refused === true
                                )}
                                onRetry={
                                  isSyntheticAcpUiSessionId(activeSessionId)
                                    ? undefined
                                    : (rid) => handleRetryTurn(rid)
                                }
                                onOpenModelSettings={
                                  onOpenSettings ? () => onOpenSettings("models") : undefined
                                }
                                onSignIn={() =>
                                  window.dispatchEvent(new window.CustomEvent("eostage:open-eostage-login"))
                                }
                                activeDownloadCount={activeDownloadCount}
                                onOpenTaskPanel={() => setPanelTab("task")}
                              />
                            </div>
                          );
                        }

                        case "stop_all": {
                          const summary = stopAllSummary(item.payload, agentTasks);
                          const line0 = summary.lines[0];
                          const text = line0 ? `${summary.title_zh}：${line0}` : summary.title_zh;
                          return (
                            <div
                              key={idx}
                              className="my-2 text-center text-xs text-sp-text-muted"
                            >
                              {text}
                            </div>
                          );
                        }

                        case "thinking": {
                          const outerActive =
                            foldMeta !== undefined
                              ? foldMeta.isActive
                              : Boolean(
                                  item.run_id &&
                                    item.run_id === activeRunId &&
                                    !activeRunParked &&
                                    !activeRunCancelling
                                );
                          const outerMaxDurationMs =
                            foldMeta && !foldMeta.isActive && foldMeta.durationMs > 0
                              ? foldMeta.durationMs
                              : undefined;
                          const outerWorkClock =
                            foldMeta &&
                            foldMeta.startedAtMs &&
                            (foldMeta.isActive || foldMeta.isPaused || foldMeta.isCancelling)
                              ? {
                                  startedAtMs: foldMeta.startedAtMs,
                                  pausedAccumMs: foldMeta.pausedAccumMs,
                                  pauseStartedAtMs: foldMeta.pauseStartedAtMs,
                                  frozenAtMs: foldMeta.frozenAtMs,
                                }
                              : undefined;
                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full select-text">
                              <AgentThinkingCard
                                status={item.status}
                                thinkingText={item.text}
                                startedAtMs={
                                  item.started_at_ms ??
                                  (item.run_id && item.run_id === activeRunId
                                    ? activeRunStartedAtMs
                                    : undefined)
                                }
                                durationMs={item.thinking_ms}
                                outerActive={outerActive}
                                maxDurationMs={outerMaxDurationMs}
                                outerWorkClock={outerWorkClock}
                                embeddedInTurn={Boolean(foldMeta)}
                                stepDetailMode={stepDetailMode}
                              />
                            </div>
                          );
                        }

                        case "question_card": {
                          if (pendingQuestionInfo && pendingQuestionInfo.idx === idx) {
                            return (
                              <div key={idx} id={`eo-stream-item-${idx}`} className="w-full select-text">
                                <AgentQuestionCard
                                  variant="inline"
                                  questionId={pendingQuestionInfo.item.question_id ?? null}
                                  titleZh={pendingQuestionInfo.item.title_zh ?? null}
                                  questionZh={pendingQuestionInfo.item.question_zh}
                                  options={pendingQuestionInfo.item.options}
                                  runId={pendingQuestionInfo.item.run_id}
                                  multiSelect={Boolean(pendingQuestionInfo.item.multi_select)}
                                  allowCustom={pendingQuestionInfo.item.allow_custom ?? true}
                                  status={pendingQuestionInfo.item.status ?? "waiting"}
                                  questions={pendingQuestionInfo.item.questions ?? null}
                                  answers={pendingQuestionInfo.item.answers ?? null}
                                  answerSummaryZh={pendingQuestionInfo.item.answer_summary_zh ?? null}
                                  submitting={
                                    Boolean(submittingQuestionId) &&
                                    submittingQuestionId === pendingQuestionInfo.item.question_id
                                  }
                                  disabled={composerActivelyBusy}
                                  onSubmitAnswers={(answers, summaryZh) =>
                                    handleQuestionSubmitAnswers(pendingQuestionInfo, answers, summaryZh)
                                  }
                                  onDismiss={() => handleQuestionDismiss(pendingQuestionInfo)}
                                  onSelectOption={(val, opt) => {
                                    const label = locale === "zh-CN" ? (opt.label_zh || val) : val;
                                    const passive = isPassiveDismissQuestionOption(val, opt.label_zh);
                                    if (passive) {
                                      void handleQuestionDismiss(pendingQuestionInfo);
                                    } else {
                                      const qid = pendingQuestionInfo.item.questions?.[0]?.id ?? "q1";
                                      void handleQuestionSubmitAnswers(
                                        pendingQuestionInfo,
                                        [{ question_id: qid, values: [val], labels_zh: [label] }],
                                        label
                                      );
                                    }
                                  }}
                                  onSubmitMulti={(vals, opts) => {
                                    const labels = opts.map((o) =>
                                      locale === "zh-CN" ? (o.label_zh || o.value) : o.value
                                    );
                                    const sep = locale === "zh-CN" ? "、" : ", ";
                                    const summary = labels.join(sep) || vals.join(sep);
                                    const qid = pendingQuestionInfo.item.questions?.[0]?.id ?? "q1";
                                    void handleQuestionSubmitAnswers(
                                      pendingQuestionInfo,
                                      [{ question_id: qid, values: vals, labels_zh: labels }],
                                      summary
                                    );
                                  }}
                                />
                              </div>
                            );
                          }
                          const qKey = questionStateKey(item, idx);
                          let settled = answeredQuestionByKey[qKey] ?? null;
                          if (!settled) {
                            for (let j = idx + 1; j < classifiedItems.length; j++) {
                              const nextIt = classifiedItems[j];
                              if (nextIt.kind === "question_card") break;
                              if (nextIt.kind === "message" && nextIt.role === "user") {
                                const userReply = nextIt.text.trim();
                                const matchedOpt = item.options.find(
                                  (o) =>
                                    o.label_zh?.trim() === userReply ||
                                    o.value.trim() === userReply
                                );
                                if (matchedOpt) {
                                  settled = {
                                    value: matchedOpt.value,
                                    values: [matchedOpt.value],
                                    label:
                                      locale === "zh-CN"
                                        ? matchedOpt.label_zh || matchedOpt.value
                                        : matchedOpt.value,
                                    passive: isPassiveDismissQuestionOption(
                                      matchedOpt.value,
                                      matchedOpt.label_zh
                                    ),
                                  };
                                } else {
                                  const parts = userReply
                                    .split(/[、,，]/)
                                    .map((p) => p.trim())
                                    .filter(Boolean);
                                  const matchedMany = item.options.filter(
                                    (o) =>
                                      parts.includes(o.label_zh?.trim() || "") ||
                                      parts.includes(o.value.trim())
                                  );
                                  if (matchedMany.length > 0) {
                                    const vals = matchedMany.map((o) => o.value);
                                    settled = {
                                      value: vals.join(","),
                                      values: vals,
                                      label: userReply,
                                      passive: false,
                                    };
                                  }
                                }
                                break;
                              }
                            }
                          }
                          const effectiveStatus =
                            item.status && item.status !== "waiting"
                              ? item.status
                              : settled
                                ? settled.passive
                                  ? "dismissed"
                                  : "answered"
                                : "superseded";
                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full select-text">
                              <AgentQuestionCard
                                questionId={item.question_id ?? null}
                                titleZh={item.title_zh ?? null}
                                questionZh={item.question_zh}
                                options={item.options}
                                runId={item.run_id}
                                multiSelect={Boolean(item.multi_select)}
                                allowCustom={item.allow_custom ?? true}
                                status={effectiveStatus}
                                questions={item.questions ?? null}
                                answers={item.answers ?? null}
                                answerSummaryZh={
                                  effectiveStatus === "dismissed"
                                    ? null
                                    : (item.answer_summary_zh ?? settled?.label ?? null)
                                }
                                selectedValue={settled?.value ?? null}
                                selectedValues={settled?.values}
                                dismissed={effectiveStatus === "dismissed"}
                                readOnly={true}
                                disabled={true}
                              />
                            </div>
                          );
                        }

                        case "gee_artifact": {
                          if (item.tool_id.startsWith("geo_vector_")) {
                            return (
                              <div key={idx} id={`eo-stream-item-${idx}`} className="w-full">
                                <GeoVectorArtifactCard
                                  key={`${activeSessionId || "local"}:${item.run_id}:${item.call_id}:${item.seq}`}
                                  toolId={item.tool_id}
                                  summary={item.summary}
                                  sessionId={activeSessionId}
                                  eventSeq={item.seq}
                                  runId={item.run_id}
                                  mapWorkspaceId={agentMapWorkspaceId}
                                  onViewOnMap={() =>
                                    void handleFocusScenesOnMap({ preferGeeLayerZoom: true })
                                  }
                                />
                              </div>
                            );
                          }
                          return (
                            <div key={idx} id={`eo-stream-item-${idx}`} className="w-full">
                              <GeeScriptConfirmCard
                                key={`${activeSessionId || "local"}:${item.run_id}:${item.call_id}:${item.seq}`}
                                toolId={item.tool_id}
                                toolArgs={item.tool_args}
                                summary={item.summary}
                                scriptPreview={item.script_preview}
                                sessionId={activeSessionId}
                                eventSeq={item.seq}
                                runId={item.run_id}
                                mapWorkspaceId={agentMapWorkspaceId}
                                onViewOnMap={() =>
                                  void handleFocusScenesOnMap({ preferGeeLayerZoom: true })
                                }
                                onOpenInCodeRunner={handleOpenGeeInCodeRunner}
                              />
                            </div>
                          );
                        }

                        case "steer_applied": {
                          const chLabel =
                            item.channel === "aside"
                              ? t("agent.steerQueue.channelAside")
                              : item.channel === "follow_up"
                                ? t("agent.steerQueue.channelFollowUp")
                                : t("agent.steerQueue.channelSteer");
                          return (
                            <div
                              key={idx}
                              id={`eo-stream-item-${idx}`}
                              data-testid="eo-steer-applied-item"
                              className="flex items-center gap-2 rounded-sp-md border border-sp-line bg-sp-card/70 px-3 py-1.5 text-xs text-sp-text-secondary"
                            >
                              <span className="shrink-0 rounded-full bg-sp-hover px-2 py-0.5 font-medium text-sp-accent">
                                {t("agent.steerQueue.appliedTimelineLabel", { channel: chLabel })}
                              </span>
                              <span className="min-w-0 flex-1 truncate text-sp-text select-text">
                                {item.text}
                              </span>
                            </div>
                          );
                        }

                        case "workspace_sync":
                        case "goal_manifest": {
                          return null;
                        }
                        default:
                          return null;
                      }
                      };

                      return turnProcessMeta.renderItemIndices.map((idx) => {
                        if (turnProcessMeta.suppressedDuplicateTerminalIndices.has(idx)) {
                          return null;
                        }
                        if (turnProcessMeta.nonFirstCollapsibleSet.has(idx)) {
                          return null;
                        }
                        const processGroup = turnProcessMeta.processGroupByFirstIdx.get(idx);
                        if (processGroup) {
                          const processGroupOuterWorkClock =
                            processGroup.startedAtMs &&
                            (processGroup.isActive ||
                              processGroup.isPaused ||
                              processGroup.isCancelling)
                              ? {
                                  startedAtMs: processGroup.startedAtMs,
                                  pausedAccumMs: processGroup.pausedAccumMs,
                                  pauseStartedAtMs: processGroup.pauseStartedAtMs,
                                  frozenAtMs: processGroup.frozenAtMs,
                                }
                              : undefined;
                          const processGroupMaxDurationMs =
                            !processGroup.isActive && processGroup.durationMs > 0
                              ? processGroup.durationMs
                              : undefined;
                          return (
                            <TurnWorkProcessTree
                              key={`turn-fold-wrap-${processGroup.turnKey}`}
                              turnKey={processGroup.turnKey}
                              turnRunId={processGroup.activeTurnRunId}
                              activeSessionId={activeSessionId}
                              isActive={processGroup.isActive}
                              isPaused={processGroup.isPaused}
                              isCancelling={processGroup.isCancelling}
                              pausedAccumMs={processGroup.pausedAccumMs}
                              pauseStartedAtMs={processGroup.pauseStartedAtMs}
                              frozenAtMs={processGroup.frozenAtMs}
                              isExpanded={processGroup.isExpanded}
                              onToggleTurn={toggleTurnExpand}
                              startedAtMs={processGroup.startedAtMs}
                              durationMs={processGroup.durationMs}
                              toolStepCount={processGroup.toolStepCount}
                              runningToolHint={processGroup.runningToolHint}
                              latestActionSummary={processGroup.latestActionSummary}
                              liveDeltaStore={liveDeltaStore}
                              hasEmbeddedLiveLeaf={processGroup.ownsActiveLiveDelta}
                              hasEmbeddedLiveThinking={processGroup.hasLiveClassifiedThinking}
                              classifiedItems={classifiedItems}
                              isContinuation={processGroup.isContinuation}
                            >
                              {processGroup.leadingInlineThinking && (
                                <AgentThinkingCard
                                  status="done"
                                  thinkingText={processGroup.leadingInlineThinking.text}
                                  durationMs={processGroup.leadingInlineThinking.durationMs}
                                  outerActive={processGroup.isActive}
                                  maxDurationMs={processGroupMaxDurationMs}
                                  outerWorkClock={processGroupOuterWorkClock}
                                  stepDetailMode={stepDetailMode}
                                  embeddedInTurn
                                />
                              )}
                              {processGroup.itemIndices.map((childIdx) =>
                                renderStreamItemNode(childIdx)
                              )}
                              {processGroup.trailingInlineThinking && (
                                <AgentThinkingCard
                                  status="done"
                                  thinkingText={processGroup.trailingInlineThinking.text}
                                  durationMs={processGroup.trailingInlineThinking.durationMs}
                                  outerActive={processGroup.isActive}
                                  maxDurationMs={processGroupMaxDurationMs}
                                  outerWorkClock={processGroupOuterWorkClock}
                                  stepDetailMode={stepDetailMode}
                                  embeddedInTurn
                                />
                              )}
                              {processGroup.ownsActiveLiveDelta &&
                                processGroup.isExpanded &&
                                activeRunId && (
                                  <ActiveEmbeddedLiveDeltaLeaf
                                    liveDeltaStore={liveDeltaStore}
                                    activeRunId={activeRunId}
                                    activeSessionId={activeSessionId}
                                    activeRunStartedAtMs={activeRunStartedAtMs}
                                    classifiedItems={classifiedItems}
                                    outerActive={processGroup.isActive}
                                    maxDurationMs={processGroupMaxDurationMs}
                                    outerWorkClock={processGroupOuterWorkClock}
                                    stepDetailMode={stepDetailMode}
                                  />
                                )}
                            </TurnWorkProcessTree>
                          );
                        }
                        return renderStreamItemNode(idx);
                      });
                      })()}
                    {runs
                      .filter(
                        (r) =>
                          r.status === "failed" &&
                          !classifiedItems.some(
                            (it) =>
                              (it.kind === "error" || it.kind === "conclusion") &&
                              it.run_id === r.run_id
                          )
                      )
                      .map((failedRun) => (
                        <div
                          key={`orphan-failed-${failedRun.run_id}`}
                          data-testid={`orphan-failed-run-${failedRun.run_id}`}
                          className="w-full flex flex-col gap-2 select-text"
                        >
                          <AgentErrorCard
                            item={{
                              kind: "error",
                              seq: 0,
                              run_id: failedRun.run_id,
                              code: "AGENT_RUN_FAILED",
                              status: "failed",
                              plan_id: null,
                              message_zh: t("agent.workbench.orphanRunFailedMsg"),
                            }}
                            reasoningOffRefused={failedRun.reasoning_off_refused === true}
                            onRetry={
                              isSyntheticAcpUiSessionId(activeSessionId)
                                ? undefined
                                : (rid) => handleRetryTurn(rid)
                            }
                            onOpenModelSettings={
                              onOpenSettings ? () => onOpenSettings("models") : undefined
                            }
                            onSignIn={() =>
                              window.dispatchEvent(new window.CustomEvent("eostage:open-eostage-login"))
                            }
                            activeDownloadCount={activeDownloadCount}
                            onOpenTaskPanel={() => setPanelTab("task")}
                          />
                        </div>
                      ))}
                    </>
                  )}

                  {/* Retained unpersisted streamed partial output after cancel/error */}
                  {Object.values(retainedPartials)
                    .filter((partial) => {
                      if (!activeSessionId || partial.sessionId !== activeSessionId) return false;
                      return !events.some((ev) => {
                        const p = (ev.payload ?? {}) as Record<string, unknown>;
                        if (p.run_id !== partial.runId) return false;
                        return (
                          ev.kind === "conclusion" ||
                          (ev.kind === "message" && p.role === "assistant")
                        );
                      });
                    })
                    .map((partial) => (
                      <div
                        key={`retained-partial-${partial.runId}`}
                        data-testid="retained-partial-assistant-msg"
                        className="w-full rounded-card border border-sp-line bg-sp-surface p-3 text-sm text-sp-text select-text"
                      >
                        <AgentMarkdownRenderer content={partial.text} />
                      </div>
                    ))}

                  {/* 首个工作过程树落盘前的实时流式预览与等待态（仅叶子组件订阅 liveDeltaStore，工作台顶层与历史轮次 0 重渲染） */}
                  {activeRunId &&
                    !turnProcessMeta.activeRunIdsWithHeader.has(activeRunId) && (
                      <ActiveStandaloneLiveDeltaLeaf
                        liveDeltaStore={liveDeltaStore}
                        activeRunId={activeRunId}
                        activeSessionId={activeSessionId}
                        activeRunStartedAtMs={activeRunStartedAtMs}
                        activeRunParked={activeRunParked}
                        activeRunParkedForQuestion={activeRunParkedForQuestion}
                        activeRunCancelling={activeRunCancelling}
                        classifiedItems={classifiedItems}
                        byRunId={turnProcessMeta.byRunId}
                        parkedClockByRun={parkedClockByRun}
                        cancellingRunFrozenAt={cancellingRunFrozenAt}
                        stepDetailMode={stepDetailMode}
                      />
                    )}
                </div>
              </div>

              {/* EOStage 右侧边缘 TimelineTicks Scrollspy 导航刻度条 */}
              {classifiedItems.length > 0 && (() => {
                const timelineAnchors = classifiedItems
                  .map((item, idx) => {
                    const isUserMsg = item.kind === "message" && item.role === "user";
                    const isMajorCard =
                      item.kind === "plan_card" ||
                      item.kind === "confirm_card" ||
                      item.kind === "gee_artifact" ||
                      item.kind === "conclusion" ||
                      item.kind === "error";
                    if (!isUserMsg && !isMajorCard) return null;
                    const tickLabel = isUserMsg
                      ? item.text.slice(0, 28)
                      : item.kind === "plan_card"
                      ? t("agent.gee.timelinePlan")
                      : item.kind === "confirm_card"
                      ? isLocalFileExportSnapshot(item.snapshot)
                        ? t("agent.confirm.exportTitle")
                        : t("agent.confirm.title")
                      : item.kind === "gee_artifact"
                      ? t("agent.gee.timelineTick")
                      : item.kind === "conclusion"
                      ? t("agent.gee.timelineConclusion")
                      : t("agent.gee.timelineError");
                    return { idx, isUserMsg, tickLabel };
                  })
                  .filter(
                    (entry): entry is { idx: number; isUserMsg: boolean; tickLabel: string } =>
                      entry !== null
                  )
                  .slice(-16);
                if (timelineAnchors.length === 0) return null;
                return (
                  <div
                    data-testid="eo-timeline-ticks"
                    aria-label={t("agent.workbench.timelineTicksAria")}
                    className="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 z-10 flex max-h-[calc(100%-5.5rem)] overflow-visible flex-col items-end gap-2 py-2.5"
                  >
                    {timelineAnchors.map(({ idx, isUserMsg, tickLabel }) => (
                      <button
                        key={`tick-${idx}`}
                        type="button"
                        data-testid="eo-timeline-tick"
                        title={tickLabel}
                        aria-label={tickLabel}
                        onClick={() => {
                          const target = scrollContainerRef.current?.querySelector(
                            `#eo-stream-item-${idx}`
                          );
                          target?.scrollIntoView({ behavior: "smooth", block: "center" });
                        }}
                        className="pointer-events-auto relative group/tick flex items-center rounded-full py-1 px-1.5 hover:bg-sp-hover/60 focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer outline-none transition-colors duration-fast"
                      >
                        <span className="pointer-events-none absolute right-full top-1/2 mr-2 -translate-y-1/2 whitespace-nowrap max-w-[180px] truncate rounded-md bg-sp-card px-2 py-0.5 text-xs text-sp-text shadow-overlay border border-sp-line opacity-0 group-hover/tick:opacity-100 group-focus-visible/tick:opacity-100 transition-opacity duration-fast">
                          {tickLabel}
                        </span>
                        <span
                          className={cn(
                            "h-[2.5px] rounded-full transition-all duration-fast",
                            isUserMsg
                              ? "w-3.5 bg-sp-text-secondary group-hover/tick:w-5 group-hover/tick:bg-sp-accent"
                              : "w-2.5 bg-sp-text-muted/60 group-hover/tick:w-4 group-hover/tick:bg-sp-text"
                          )}
                        />
                      </button>
                    ))}
                  </div>
                );
              })()}
            </div>

            {/* 底部输入框区（EOStage 同心圆 InputShell；ask_user_question 已按时间顺序内联渲染在对话流中） */}
              <div className="relative px-3 pb-3 pt-1 bg-sp-surface shrink-0">
                {/* 距底 >120px 时在输入框顶部右缘停靠单圆形下箭头回底按钮，绝不遮挡正文或代码块 */}
                {showScrollBottomBtn && (
                  <div
                    data-testid="agent-scroll-bottom-dock"
                    data-position="composer-top-right"
                    className="pointer-events-none absolute -top-10 right-4 z-20 flex justify-end"
                  >
                    <button
                      type="button"
                      data-testid="btn-jump-latest"
                      onClick={() => scrollToBottom(true)}
                      aria-label={t("agent.workbench.jumpLatest")}
                      title={t("agent.workbench.jumpLatest")}
                      className="pointer-events-auto flex h-8 w-8 items-center justify-center rounded-full bg-sp-surface border border-sp-line text-sp-text shadow-modal hover:bg-sp-hover hover:border-sp-accent/50 transition-all duration-fast ease-sp cursor-pointer"
                    >
                      <ArrowDown className="h-4 w-4 text-sp-accent" />
                    </button>
                  </div>
                )}
                <div
                  className="max-w-[712px] mx-auto flex flex-col gap-2"
                  data-testid="agent-active-composer-shell"
                >
                  {renderTrackIsolationBanner()}
                  {acpQuestions.length > 0 && (
                    <div className="flex flex-col gap-2" data-testid="acp-questions-container">
                      {acpQuestions.map((q) => (
                        <AcpQuestionCard
                          key={q.event.requestId}
                          event={q.event}
                          status={q.status}
                          summaryText={q.summaryText}
                          submitting={q.submitting}
                          errorMessage={q.errorMessage}
                          onSubmit={(submission) =>
                            handleAcpRespondQuestion(q.event.requestId, submission)
                          }
                        />
                      ))}
                    </div>
                  )}
                  {!isFixtureMode &&
                    isRealDesktop &&
                    (Boolean(selectedAcpAdapter) ||
                      isSyntheticAcpUiSessionId(activeSessionId) ||
                      Boolean(acpReadOnlyNotice)) && (
                      <AcpSessionControlsBar
                        showHistoryTrigger
                        availableModels={acpModels.availableModels}
                        currentModelId={acpModels.currentModelId}
                        switchingModel={acpModels.switching}
                        onSelectModel={handleAcpSetModel}
                        historyItems={acpHistoryItems}
                        historyLoading={acpHistoryLoading}
                        resumingHistoryId={acpResumingHistoryId}
                        deletingHistoryId={acpDeletingHistoryId}
                        onRefreshHistory={() => void refreshAcpHistory()}
                        onResumeHistory={handleAcpResumeHistory}
                        onDeleteHistory={handleAcpDeleteHistory}
                        readOnlyNotice={acpReadOnlyNotice}
                        onStartNewAcpSession={handleAcpStartNewFromReadOnly}
                      />
                    )}
                  <AgentComposer
                    compact
                    focusNonce={composerFocusNonce}
                    eyebrow={
                      <AgentComposerEyebrow
                        hasBoundAoi={Boolean(workbenchAoi)}
                        aoiLabel={aoiLabel}
                        onOpenMap={() => openSplitPanel("map")}
                        onSelectAdminRegion={onLocateAdminBoundary}
                        onClearAoi={onClearLayers}
                        sourceLabel={resolveAgentSessionSourceLabel({
                          batches: effectiveBatchCollection.batches,
                          activeFilter: effectiveBatchCollection.activeFilter,
                          scenes: effectiveScenes,
                          effectiveResourceId: effectiveActiveResourceId,
                          fallbackSourceId: sourceId,
                          sourceNames,
                          batchLabelsById,
                        })}
                        scenesCount={composerTotalScenesCount}
                        checkedCount={checkedSceneIds.size}
                        onOpenResults={() => openSplitPanel("results")}
                        activeTaskCount={sessionTaskProgress.activeTaskCount}
                        completedTaskCount={sessionTaskProgress.completedTaskCount}
                        onOpenTasks={() => openSplitPanel("task")}
                        queuedMessages={queuedMessages}
                        isSteering={isSteering}
                        onSteerQueued={handleSteerQueued}
                        onEditQueued={handleEditQueued}
                        onRemoveQueued={handleRemoveQueued}
                        isRunning={composerActivelyBusy}
                        awaitingUserResponse={Boolean(activeRunId && activeRunParked)}
                        steerQueue={visibleSteerQueue}
                        onEnqueueSteer={handleEnqueueSteer}
                        onWithdrawSteer={handleWithdrawSteer}
                        onClearSteerQueue={handleClearSteerQueue}
                        workbenchHandoff={
                          pendingWorkbenchHandoff && workbenchHandoffLabel
                            ? {
                                label: workbenchHandoffLabel,
                                onDismiss: () => {
                                  setAttachmentError(null);
                                  if (onCancelWorkbenchHandoff) {
                                    onCancelWorkbenchHandoff(pendingWorkbenchHandoff.id);
                                  } else {
                                    onDismissWorkbenchHandoff?.(pendingWorkbenchHandoff.id);
                                  }
                                },
                                onOpenMap: () => openSplitPanel("map"),
                              }
                            : null
                        }
                      />
                    }
                    value={inputText}
                    onInputChange={setInputText}
                    onSubmit={handleSendMessage}
                    busy={composerActivelyBusy}
                    isRunning={Boolean(activeRunId)}
                    onStop={handleCancelRun}
                    allowSendWhileBusy
                    attachments={composerAttachments}
                    sessionHasImages={sessionHasImages}
                    onAddAttachments={handleAddComposerAttachments}
                    onRemoveAttachment={handleRemoveComposerAttachment}
                    onLoadGisAttachmentToMap={handleLoadGisAttachmentToMap}
                    nativeDragOver={agentNativeDragOver}
                    attachmentError={attachmentError}
                    hasWorkbenchHandoff={Boolean(pendingWorkbenchHandoff)}
                    manualWorkbenchHandoff={manualWorkbenchHandoffAvailability}
                    onPullFromManualWorkbench={onPullFromManualWorkbench}
                    sendTitleOverride={
                      composerActivelyBusy
                        ? busySendMode === "steer"
                          ? t("agent.queue.sendToSteerHint")
                          : t("agent.queue.sendToQueueHint")
                        : undefined
                    }
                    channelReadiness={effectiveChannelReadiness}
                    readOnlyBlockedReason={activeReadOnlyBlockedReason}
                    channels={channels}
                    sessionId={activeSessionId || null}
                    modelStale={modelStale}
                    onModelChange={handleModelSelectionChange}
                    acpAdapters={acpAdapters}
                    selectedAcpAdapter={selectedAcpAdapter}
                    onAcpAdapterSelect={handleAcpAdapterSelect}
                    onChannelGoSettings={() => onOpenSettings?.("models")}
                    onOpenPerfSettings={() => onOpenSettings?.("performance_usage")}
                    contextRuns={calibratedContextRuns}
                    contextEvents={events}
                    compactionStatus={latestCompactionStatus}
                    permissionView={displayedPermissionViewValue}
                    permissionStatus={permissionStatus}
                    permissionPending={pendingSessionMode !== null}
                    onPermissionSelect={handlePermissionSelect}
                    onPermissionSetGlobal={handlePermissionSetGlobal}
                    onPermissionClearSession={handlePermissionClearSession}
                    onDrawRect={handleDrawRectAction}
                    onOpenAdminRegion={onLocateAdminBoundary}
                    onVectorFile={(file) => { void handleVectorFile([file]); }}
                    onVectorFiles={(files) => { void handleVectorFile(files); }}
                    onPickVectorFiles={handlePickVectorFiles}
                    vectorBusy={vectorBusy}
                    vectorError={vectorError}
                    placeholder={
                      composerActivelyBusy
                        ? busySendMode === "steer"
                          ? t("agent.queue.sendToSteerHint")
                          : t("agent.queue.sendToQueueHint")
                        : t("agent.composer.continuePlaceholder")
                    }
                  />
                </div>
              </div>
            </section>
          )}

          {/* 对话区与面板可拖拽分割条（集成 CDS 双纹胶囊拖拽手柄） */}
          {isPanelOpen && panelMode === "docked" && effectivePanelWidth !== null && (
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label={t("agent.workbench.resize")}
              tabIndex={0}
              aria-valuenow={Math.round(effectivePanelWidth)}
              onPointerDown={handleSeparatorPointerDown}
              onKeyDown={handleSeparatorKeyDown}
              onDoubleClick={handleResetPanelWidth}
              className={cn(
                "group relative z-20 flex h-full shrink-0 cursor-col-resize items-center justify-center outline-none select-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                dragPanelCollapsed || panelClosingAnim ? "w-0 overflow-hidden" : "w-2"
              )}
            >
              <div
                className={cn(
                  "h-full w-px transition-colors duration-fast ease-sp",
                  isDraggingSeparator
                    ? "bg-sp-line"
                    : "bg-transparent group-hover:bg-sp-line group-focus-visible:bg-sp-line"
                )}
              />
              <span
                aria-hidden="true"
                data-testid="cds-split-pill"
                className={cn("cds-split-pill", isDraggingSeparator && "is-dragging")}
              >
                <span />
                <span />
              </span>
            </div>
          )}

          {/* 右侧面板 */}
          {renderSidePanel()}
        </div>
      </div>

      {/* 多要素矢量导入选择与合并弹窗 */}
      {pendingVectorPreview && (
        <VectorFeaturePickerModal
          open={true}
          preview={pendingVectorPreview.preview}
          busy={vectorBusy}
          onConfirm={handleConfirmVectorPicker}
          onCancel={() => {
            setPendingVectorPreview(null);
            setVectorError(null);
          }}
        />
      )}

      {/* 撤回并编辑确认弹窗 */}
      <AgentRevertConfirmDialog
        open={revertTarget !== null}
        isRunning={Boolean(activeRunId)}
        onCancel={() => setRevertTarget(null)}
        onConfirm={async (restoreWorkspace) => {
          if (!revertTarget) return;
          const target = revertTarget;
          setRevertTarget(null);
          await handleConfirmRevertAndEdit(
            target.beforeSeq,
            target.originalText,
            restoreWorkspace,
            target.attachments
          );
        }}
      />

      {/* 对话已发送图片大图预览灯箱 */}
      <ImageLightboxModal
        open={messageLightbox !== null}
        images={messageLightbox?.images ?? []}
        initialIndex={messageLightbox?.initialIndex ?? 0}
        onClose={() => setMessageLightbox(null)}
      />

      <GeoLineageDrawer
        open={lineageDrawerState.open}
        workspaceId={lineageDrawerState.workspaceId ?? activeWorkspaceV2?.workspace.workspace_id ?? null}
        initialRunId={lineageDrawerState.runId}
        onClose={() => setLineageDrawerState({ open: false, workspaceId: null, runId: null })}
      />
    </div>
  );
}

interface AdaptivePanelPillNavbarProps {
  panelTab: PanelTab;
  onSelectTab: (tab: PanelTab) => void;
  mapLabel: string;
  resultsLabel: string;
  taskTitle: string;
  taskLabel: string;
  filesLabel: string;
  auxTabs?: readonly McpAuxPaneDescriptor[];
  onCloseAuxTab?: (tabId: AuxPanelTabId) => void;
  closeAuxTabLabel?: string;
}

function AdaptivePanelPillNavbar({
  panelTab,
  onSelectTab,
  mapLabel,
  resultsLabel,
  taskTitle,
  taskLabel,
  filesLabel,
  auxTabs = [],
  onCloseAuxTab,
  closeAuxTabLabel = "Close",
}: AdaptivePanelPillNavbarProps) {
  const [hoveredTab, setHoveredTab] = useState<PanelTab | null>(null);
  const [focusedTab, setFocusedTab] = useState<PanelTab | null>(null);
  const navRef = useRef<HTMLDivElement | null>(null);
  const tabRefs = useRef<Record<string, HTMLButtonElement | null>>({
    map: null,
    results: null,
    task: null,
    files: null,
  });
  const labelRefs = useRef<Record<string, HTMLSpanElement | null>>({
    map: null,
    results: null,
    task: null,
    files: null,
  });

  const [labelWidths, setLabelWidths] = useState<Record<string, number>>({
    map: 28,
    results: 64,
    task: 76,
    files: 36,
  });

  const items = useMemo(() => {
    const base: Array<{
      key: PanelTab;
      icon: typeof MapIcon;
      label: string;
      title: string;
      ariaLabel: string;
      auxId?: AuxPanelTabId;
    }> = [
      {
        key: "map",
        icon: MapIcon,
        label: mapLabel,
        title: mapLabel,
        ariaLabel: mapLabel,
      },
      {
        key: "results",
        icon: List,
        label: resultsLabel,
        title: resultsLabel,
        ariaLabel: resultsLabel,
      },
      {
        key: "task",
        icon: ClipboardList,
        label: taskLabel,
        title: taskTitle,
        ariaLabel: taskLabel,
      },
      {
        key: "files",
        icon: FolderOpen,
        label: filesLabel,
        title: filesLabel,
        ariaLabel: filesLabel,
      },
    ];
    for (const aux of auxTabs) {
      base.push({
        key: aux.id,
        icon: Blocks,
        label: aux.title,
        title: `${aux.title} (${aux.connectorId})`,
        ariaLabel: aux.title,
        auxId: aux.id,
      });
    }
    return base;
  }, [mapLabel, resultsLabel, taskTitle, taskLabel, filesLabel, auxTabs]);

  useEffect(() => {
    const measureLabels = () => {
      const next: Record<string, number> = {
        map: 28,
        results: 64,
        task: 76,
        files: 36,
      };
      for (const item of items) {
        const el = labelRefs.current[item.key];
        if (el && el.scrollWidth > 0) {
          next[item.key] = Math.ceil(el.scrollWidth) + 2;
        } else {
          next[item.key] = Math.min(140, Math.max(24, item.label.length * 10 + (item.auxId ? 20 : 4)));
        }
      }
      setLabelWidths((prev) => {
        const prevKeys = Object.keys(prev);
        const nextKeys = Object.keys(next);
        if (prevKeys.length === nextKeys.length && nextKeys.every((k) => prev[k] === next[k])) {
          return prev;
        }
        return next;
      });
    };
    measureLabels();
    let rafId: number | null = null;
    if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
      rafId = window.requestAnimationFrame(measureLabels);
    }
    return () => {
      if (rafId !== null && typeof window !== "undefined" && typeof window.cancelAnimationFrame === "function") {
        window.cancelAnimationFrame(rafId);
      }
    };
  }, [items]);

  // 单阶段确定性几何同步：不通过 ResizeObserver 追踪过渡中间态（消除双重弹簧滞后与回弹打架），
  // 在 hover/click 触发的第 0 帧即给出最终目标 left 与 width，与标签宽度用同一条 260ms 曲线同步插值。
  const indicatorRect = useMemo(() => {
    const NAV_PAD = 3;
    const NAV_GAP = 4;
    const BTN_CLOSED_W = 34; // 左右 padding 10px*2 + 图标 14px
    const LABEL_GAP = 6;
    let left = NAV_PAD;
    let width = BTN_CLOSED_W + LABEL_GAP + (labelWidths[panelTab] ?? 64);
    for (const item of items) {
      const expanded =
        item.key === panelTab ||
        hoveredTab === item.key ||
        focusedTab === item.key;
      const itemW = expanded
        ? BTN_CLOSED_W + LABEL_GAP + (labelWidths[item.key] ?? 64)
        : BTN_CLOSED_W;
      if (item.key === panelTab) {
        width = itemW;
        break;
      }
      left += itemW + NAV_GAP;
    }
    return { left, width };
  }, [panelTab, hoveredTab, focusedTab, labelWidths, items]);

  return (
    <div
      ref={navRef}
      role="tablist"
      data-testid="agent-adaptive-pill-nav"
      data-active-tab={panelTab}
      className="sp-adaptive-pill-nav shrink-0 whitespace-nowrap"
      onMouseLeave={() => setHoveredTab(null)}
    >
      <div
        aria-hidden="true"
        data-testid="agent-panel-pill-indicator"
        data-active-tab={panelTab}
        className="sp-adaptive-pill-indicator"
        style={{
          transform: `translate3d(${indicatorRect.left}px, 0, 0)`,
          width: `${indicatorRect.width}px`,
        }}
      />
      {items.map((item) => {
        const Icon = item.icon;
        const isActive = panelTab === item.key;
        const isExpanded = isActive || hoveredTab === item.key || focusedTab === item.key;
        const measuredW = labelWidths[item.key] ?? 64;
        return (
          <button
            key={item.key}
            ref={(el) => {
              tabRefs.current[item.key] = el;
            }}
            type="button"
            role="tab"
            data-testid={`agent-panel-tab-${item.key}`}
            data-expanded={isExpanded ? "true" : "false"}
            aria-selected={isActive}
            onClick={() => onSelectTab(item.key)}
            onMouseEnter={() => setHoveredTab(item.key)}
            onFocus={() => setFocusedTab(item.key)}
            onBlur={() => setFocusedTab((prev) => (prev === item.key ? null : prev))}
            title={item.title}
            aria-label={item.ariaLabel}
            className={cn(
              "sp-adaptive-pill-btn shrink-0 whitespace-nowrap text-xs font-medium",
              isActive && "is-active"
            )}
          >
            <Icon className="w-3.5 h-3.5 shrink-0" />
            <span
              data-testid={`agent-panel-tab-label-wrap-${item.key}`}
              style={
                {
                  "--sp-pill-label-w": `${measuredW}px`,
                } as React.CSSProperties
              }
              className={cn(
                "sp-adaptive-pill-label-wrap",
                isExpanded && "is-expanded"
              )}
            >
              <span
                ref={(el) => {
                  labelRefs.current[item.key] = el;
                }}
                className="sp-adaptive-pill-label inline-flex items-center gap-1 whitespace-nowrap"
              >
                <span className="max-w-[108px] truncate">{item.label}</span>
                {item.auxId && onCloseAuxTab && (
                  <span
                    role="button"
                    tabIndex={-1}
                    data-testid={`agent-panel-tab-close-${item.auxId}`}
                    aria-label={closeAuxTabLabel}
                    title={closeAuxTabLabel}
                    onClick={(ev) => {
                      ev.stopPropagation();
                      onCloseAuxTab(item.auxId!);
                    }}
                    className="inline-flex h-3.5 w-3.5 items-center justify-center rounded-full hover:bg-sp-hover"
                  >
                    <X className="h-2.5 w-2.5" />
                  </span>
                )}
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
}
