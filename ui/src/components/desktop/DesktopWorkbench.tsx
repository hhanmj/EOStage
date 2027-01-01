import React, { Suspense, useState, useEffect, useLayoutEffect, useCallback, useMemo, useRef } from "react";
import { cn } from "@/lib/utils";
import {
  getCurrentLocale,
  translate as translateMessage,
  useI18n,
} from "@/i18n";
import { TIANDITU_TOKEN_UPDATED_EVENT } from "@/lib/mapRuntimeCredentials";

function dispatchPendingAccountCardFocus(accountId?: string) {
  if (accountId && typeof window !== "undefined") {
    try {
      window.sessionStorage?.setItem("eostage:pending-focus-account", accountId);
    } catch {
      // ignore storage errors
    }
    window.dispatchEvent(new window.CustomEvent("eostage:focus-account-card", { detail: { accountId } }));
  }
}
import { DesktopTitlebar, type WorkbenchPanelToggles } from "./DesktopTitlebar";
import { DesktopWelcomeOnboarding, WELCOME_ONBOARDING_STORAGE_KEY } from "./DesktopWelcomeOnboarding";
import {
  DesktopGuidedTour,
  GuidedTourPromptBanner,
  GUIDED_TOUR_STORAGE_KEY,
  computeGuidedTourCatalogSummary,
  type GuidedTourStepConfig,
} from "./DesktopGuidedTour";
import { recordSubsetSizeEstimate } from "@/lib/subsetSizeEstimateRegistry";
import {
  computeXyzTileCoverageBbox,
  estimateXyzTilesForBbox,
  getXyzSourceMaxZoom,
  normalizeXyzZooms,
} from "@/lib/xyzTileEstimator";
import { parseCustomTileHeadersText } from "@/lib/ovitalTileTemplate";
import {
  type WaybackPeriodSelection,
  type WaybackSyncedResultsPayload,
  type WaybackVersion,
  aggregateWaybackGroupPeriods,
  buildWaybackSceneRows,
  canStartWaybackRowDownload,
  filterWaybackScenesForPeriods,
  formatWaybackSubfolderName,
  isValidWaybackVersionId,
  joinOutputSubdir,
  resolveEffectiveXyzZooms,
  scaleWaybackEstimateForPeriods,
  syncWaybackRowsWithZoomEstimate,
  waybackTileUrlTemplate,
} from "@/lib/waybackClient";
import { createRouteRevisionController } from "@/lib/routeRevisionGuard";

import { DesktopActivityRail, SHELL_FONT_SIZES, MIN_SHELL_FONT_SIZE, MAX_SHELL_FONT_SIZE, DEFAULT_SHELL_FONT_SIZE } from "./DesktopActivityRail";
import { notifyMapResizeSettledNextFrame } from "@/lib/deferredMapResize";
import {
  SEARCH_FILTER_SCHEMA_CATALOG,
  initialSearchFilterDraft,
  type SearchFilterDraft,
} from "@/lib/searchFilterSchema";
import { getDataSourceFilterSpec } from "@/lib/dataSourceFilterContract";
import {
  buildOpenGeodataDownloadBatchRequest,
  canUseExternalDirectBatch,
} from "@/lib/externalDirectDownload";
import {
  bboxToGeoJsonPolygon,
  mapOpenGeodataResponseToScenes,
} from "@/lib/openGeodataSceneMapper";
import {
  defaultRecentDateRange,
  resolveDateWindowOnResourceSwitch,
  type DateRange,
} from "@/lib/resourceSwitchDateWindow";
import {
  toolResultLine,
  orbitDownloadResultLine,
  demStartResultLine,
} from "@/shell/api/manualConditionsLogic";
import {
  isRowSelectable,
  selectableIds,
  createTaskErrorText,
  createTaskOutcomeNotice,
  togglePageSelection,
  toggleRowInAllMatch,
  togglePageInAllMatch,
  type TaskOutcomeNotice,
} from "@/shell/api/resultListLogic";
import {
  effectiveGroupStatus,
  groupOrbitCompanionTasks,
} from "@/shell/api/orbitChildRows";
import {
  parseShellRoute,
  resolveInitialRoute,
  initialHashToWrite,
  routeMeta,
  readLastRoute,
  writeLastRoute,
  shellStorage,
  type ShellRoute,
} from "@/shell/api/shellRoutes";
import type { AgentSpatialArtifact } from "./DesktopAgentDrawer";
import { DesktopAgentWorkbench, stopAllFixtureFactory } from "./DesktopAgentWorkbench";
import { subscribeDesktopHostEvent } from "@/lib/desktopHostEvents";
import {
  syncActiveWorkspaceV2ForSession,
  workspaceV2Create,
  workspaceV2List,
  workspaceV2PickDirectory,
  workspaceV2SelectActive,
} from "@/lib/workspaceComputeBridge";
import { useAgentSessionShell } from "./agentSessionHooks";
import { createLatestResultGate } from "@/shell/api/latestResultGate";
import {
  createSessionClearGenerations,
  hydrateAgentSessionBatchIfCurrent,
} from "@/shell/api/agentSessionHydration";
import { LazyChunkErrorBoundary, lazyWithRetry } from "./LazyChunkErrorBoundary";
const importAgentHistoryPage = () => import("./AgentHistoryPage");
const AgentHistoryPage = lazyWithRetry(() =>
  importAgentHistoryPage().then((m) => ({ default: m.AgentHistoryPage })),
);
import { ManualWorkbench } from "./ManualWorkbench";
import { InsarProcessingPage } from "./InsarProcessingPage";
import type { InsarMapOverlayBinding } from "./InsarMapOverlay";
import {
  normalizeVelocityColormap,
  type InsarStretchMode,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";
import {
  syncInsarOverlayToUnifiedStore,
  upsertInsarOverlayInUnifiedStore,
} from "@/lib/mapLayers/layerInputHelpers";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import type { MapWorkspaceId } from "@/lib/mapLayers/unifiedTypes";
import {
  buildInsarMapOverlayFromResult,
  createInsarMapGenerationTracker,
  getInsarOverlayCapabilities,
  type InsarMapInspectMode,
  type InsarMapOverlayLayer,
} from "@/lib/insarMapOverlay";
import {
  buildHyp3DinsarOverlayLayer,
  insarDinsarQueryPixel,
  insarDinsarRenderOverlay,
  type Hyp3DinsarLayerKind,
  type Hyp3DinsarPixelQueryResult,
} from "@/shell/api/insarDinsar";
import { inspectLocalGisFile, pushLocalGisResultToMapLayer } from "@/lib/localGisDrop";
import {
  insarMintpyApplyCorrections,
  insarMintpyQueryPixel,
  insarMintpyQueryResult,
} from "@/shell/api/insarMintpy";
import { extractHyp3ErrorMessage } from "@/shell/api/hyp3";
import type {
  MintpyOverviewData,
  MintpyPixelData,
} from "./InsarMintpyResultPanel";
import type { SyncedAgentMapLayer } from "@/components/WorkbenchMap";
import {
  recommendedPlaceLabelModeForBasemap,
  type PlaceLabelMode,
} from "@/lib/mapPlaceLabels";
import {
  getWorkbenchToolOptions,
  updateWorkbenchToolOptions,
  subscribeWorkbenchToolOptions,
  getActiveDatasetProvider,
  setActiveDatasetProvider,
  isMultiProviderDataset,
  MULTI_PROVIDER_CONFIGS,
  parentDirFromPath,
  resolveEffectiveDemSourceDatum,
  type WorkbenchToolOptionsSnapshot,
} from "./ManualConditionsPanel";
const importDataSourceCatalogModal = () => import("./DataSourceCatalogModal");
const DataSourceCatalogModal = lazyWithRetry(() =>
  importDataSourceCatalogModal().then((m) => ({ default: m.DataSourceCatalogModal })),
);
import {
  canonicalSourceDisplayName,
  CATALOG_METADATA_REGISTRY,
  localizedSourceDisplayName,
} from "@/lib/dataSourceCatalogLogic";
import { filterGeePublicCatalog, isStaticGeeAssetId, type GeeCatalogTheme } from "@/lib/geePublicCatalogIndex";
import {
  extractGeodataRasterOverlayFromResponse,
  type GeodataRasterOverlaySpec,
} from "@/components/WorkbenchMap";
import { canSceneShowMapPreview } from "@/hooks/useWorkbenchMapPreview";
import {
  LandsatDownloadConfirmation,
  isMpcLandsatScene,
  type LandsatDownloadRequest,
} from "./LandsatDownloadConfirmation";
import {
  isTemporarySystemDownloadPath,
  nonTemporaryOutputDir,
  TEMPORARY_DOWNLOAD_PATH_ERROR_ZH,
} from "@/lib/storagePathValidation";
import {
  beginOptimisticLastDownloadDir,
  hydrateLastDownloadDirFromDesktop,
  readLastDownloadDir,
  rememberLastDownloadDir,
  resolvePreferredDownloadDir,
  rollbackLastDownloadDirIfEpoch,
  subscribeLastDownloadDirChange,
  type OptimisticLastDownloadDirToken,
} from "@/lib/lastDownloadDir";
import {
  agentBatchViewKey,
  agentMergedBatchViewKey,
  copyResultBatchViewState,
  pickNextMultiSourceBatchColor,
  peekResultBatchViewState,
  pruneResultBatchCheckedIds,
  removeResultBatchViewState,
  removeResultBatchViewStatesByPrefix,
  setResultBatchCheckedIds,
  workbenchBatchViewKey,
} from "@/lib/resultBatchViewStateStore";
import {
  buildDetachedWorkbenchHandoffPatch,
  canonicalAgentDatasetShortName,
  filterBatchCollectionByAoi,
  findAgentSceneBatchOwner,
  cacheImportedAgentWorkbenchBatch,
  getAgentSessionWorkspaceState,
  importAgentWorkbenchBatch,
  dropAgentSessionWorkspaceCache,
  peekAgentSessionWorkspaceState,
  projectAgentSessionBatchCollection,
  reconcileAgentSessionWorkspaceAfterTruncate,
  resolveAgentSessionSourceLabel,
  resolveAgentTitlebarSceneCount,
  setAgentSessionWorkspaceCacheState,
  setAgentSessionBatchFilter,
  setAgentSessionWorkspaceState,
  upsertAgentSessionBatch,
  type AgentSessionBatchEntry,
  type AgentSessionWorkspacePatch,
  type AgentSessionWorkspaceState,
} from "@/shell/api/agentSessionWorkspace";
import {
  buildWorkbenchSelectionSignature,
  clearScopedWorkbenchHandoffForSession,
  computeBboxFromPolygonGeometry,
  computeBboxUnionForSync,
  computeManualWorkbenchHandoffAvailability,
  computeSmartWorkbenchReferenceState,
  createWorkbenchHandoffOrchestrator,
  createWorkbenchHandoffSnapshot,
  dismissScopedWorkbenchHandoff,
  findMatchingMultiSourceBatchIndex,
  inferSearchParamsFromSyncedScenes,
  normalizeReverseSyncPolygonGeometry,
  normalizeReverseSyncResourceId,
  rebindScopedWorkbenchHandoffOnSessionCreated,
  reconcileScopedWorkbenchHandoffOnSessionChange,
  resolveAgentReverseSyncFromWorkspace,
  resolveAllAgentReverseSyncBatches,
  resolveManualWorkbenchHandoffSelectedSceneIds,
  resolvePendingWorkbenchHandoffForSession,
  restoreScopedWorkbenchHandoffIfEmpty,
  type HandoffPreStateSnapshot,
  type ScopedWorkbenchHandoff,
  type WorkbenchBatchFilterSnapshot,
  type WorkbenchHandoffSnapshot,
  type WorkbenchMultiSourceBatch,
} from "@/shell/api/workbenchAgentHandoff";
import {
  isSentinel1OrbitApplicable,
  getPreciseOrbitPreference,
  setPreciseOrbitPreference,
  getOrbitPreferenceSourceKey,
} from "@/lib/preciseOrbitPreferences";
import {
  type CompanionState,
  getDefaultPreciseOrbit,
  getSavedCompanionOrbitPreference,
  setSavedCompanionOrbitPreference,
  getSavedCompanionDemPreference,
  setSavedCompanionDemPreference,
  getSavedCompanionDemExportOptions,
  setSavedCompanionDemExportOptions,
  getSavedCompanionGacosPreference,
  setSavedCompanionGacosPreference,
  buildAllMatchUnionEnvelopeScene,
  getSavedCompanionExtentMode,
  isSentinel1Resource,
  mergeCompanionWarnings,
  resolveAuxiliaryExtent,
  startCompanionDemForExplicitBbox,
} from "@/lib/companionDownloadLogic";
import {
  executeCompanionGacosRequest,
  executeStandaloneGacosRequest,
  extractGacosDatesAndUtcFromScenes,
  mergeGacosDatesText,
  parseGacosManualDatesList,
  resolveFullSentinel1BatchForGacos,
  resolveSelectedSentinel1ScenesForGacos,
  splitGacosDatesIntoBatches,
  type GacosBatchSubmitState,
} from "@/lib/companionGacosFlow";
import { resolveFinalCompanionBurstScenes } from "@/lib/s1BurstSafePlanFallback";
import { projectExtraS1EsdBurstInputs } from "@/lib/extraS1EsdBurstInput";
import { DownloadDestinationConfirmation } from "@/components/DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft, type DownloadAcquisitionDraft } from "@/lib/downloadDestinationConfirmation";
import { DesktopBhoonidhiAccountPanel, DesktopCdseAccountPanel, DesktopEarthdataAccountPanel, DesktopUsgsAccountPanel } from "./DesktopAccountPanels";
import {
  notifyAccountAuthInvalidated,
  prewarmAccountsMonitoringOnStartup,
} from "@/shell/components/settings/AccountsSettingsTab";
import {
  PREPARATION_CREATED_FALLBACK_TIMEOUT_MS,
  reconcilePendingPreparations,
  stampPendingPreparationCreated,
  upsertFailedPendingPreparation,
  type DesktopPendingDownloadPreparation,
  type DownloadTaskItem,
  type TaskOutputRef,
} from "@/lib/pendingDownloadPreparations";
const importDesktopDownloadDrawer = () => import("./DesktopDownloadDrawer");
const DesktopDownloadDrawer = lazyWithRetry(() =>
  importDesktopDownloadDrawer().then((m) => ({ default: m.DesktopDownloadDrawer })),
);
import { GlobalCommandPalette } from "./GlobalCommandPalette";
import { notifySessionsChanged, subscribeSessionsChanged } from "./useSessionOrganizer";
import { defaultUnifiedClient } from "@/shell/api/unifiedClient";
import type {
  ExistingDownloadCheckItem,
} from "@/shell/api/types";
import { useDownloadPrecheck } from "@/components/desktop/useDownloadPrecheck";
const importDownloadCenterPage = () => import("./DownloadCenterPage");
const DownloadCenterPage = lazyWithRetry(() =>
  importDownloadCenterPage().then((m) => ({ default: m.DownloadCenterPage })),
);
const importPluginsAndSkillsPage = () => import("./PluginsAndSkillsPage");
const PluginsAndSkillsPage = lazyWithRetry(() =>
  importPluginsAndSkillsPage().then((m) => ({ default: m.PluginsAndSkillsPage })),
);

function LazySurfaceFallback() {
  return (
    <div
      data-testid="lazy-surface-loading"
      className="flex flex-1 min-w-0 h-full items-center justify-center bg-sp-canvas text-xs text-sp-text-muted"
    >
      <span className="inline-block h-4 w-4 animate-spin rounded-full border-2 border-sp-line border-t-sp-accent" />
    </div>
  );
}
import {
  deriveTaskEvents,
  readNotificationState,
  writeNotificationState,
  mergeNotificationEvents,
  markRead,
  markAllRead,
  clearReadNotifications,
  type NotificationItem,
  type NotificationState,
} from "@/shell/api/notificationBell";
import {
  SettingsModal,
  readLastSettingsCategory,
  rememberSettingsCategory,
  type SettingsCategory,
} from "@/components/SettingsModal";
import { normalizeSettingsCategory } from "@/shell/api/settingsEntries";
import { InplaceLoginCard } from "@/shell/components/InplaceLoginCard";
import { StatusStateCard } from "@/shell/components/StatusStateCard";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateWireframe } from "@/components/ui/EmptyStateVisuals";
import { StorageSettingsTab } from "@/shell/components/settings/StorageSettingsTab";
import { AdminBoundaryModal } from "./AdminBoundaryModal";
import { RuntimeComponentPromptModal } from "./RuntimeComponentPromptModal";
import {
  detectMissingComponentsFromError,
  findMissingRuntimeComponents,
  requiredComponentsForDemConversion,
  type RequiredRuntimeComponentId,
  type RuntimeComponentPromptReason,
} from "@/lib/runtimeComponentRequirement";
import { EOStageLoginModal } from "./EOStageLoginModal";
import { EOStageBillingModal, type BillingModalTab } from "./EOStageBillingModal";
import { AppUpdateDialog, type AppUpdateDialogStatusMessage } from "./AppUpdateDialog";
import {
  cancelAppUpdateDownload,
  checkAppUpdate,
  downloadAndApplyAppUpdate,
  openExternalUrl,
} from "@/lib/bridge";
import {
  type AppUpdateCheckResultView,
  type AppUpdateDownloadProgress,
  type CoordinatedUpdateCheckOutcome,
  UPDATE_CHECK_STARTUP_DELAY_MS,
  canInstallInApp,
  computeNextUpdateCheckDelayMs,
  createUpdateAttemptId,
  formatVersionDisplay,
  isUpdateCancelledError,
  isVersionSkipped,
  resolveAppUpdateErrorDisplay,
  normalizeVersionTag,
  readAutoCheckEnabled,
  readAutoUpdateEnabled,
  readLastAutoTriggeredVersion,
  readLastUpdateCheckAt,
  mergeUpdateProgressEvent,
  readSeenUpdateNotificationVersion,
  readSkippedUpdateVersion,
  resolveInstallSuccessMessage,
  shouldAcceptUpdateProgressEvent,
  shouldRecordUpdateCheckCooldown,
  shouldRunPeriodicUpdateCheck,
  subscribeAutoUpdatePreferenceChanged,
  writeLastAutoTriggeredVersion,
  writeLastUpdateCheckAt,
  writeSeenUpdateNotificationVersion,
  writeSkippedUpdateVersion,
} from "@/shell/api/appUpdateUi";
import {
  eostageAccountLogout,
  eostageAccountStatus,
  notifyEOStageAccountChanged,
  subscribeEOStageAccountChanged,
  type EOStageAccountStatus,
} from "@/shell/api/eostageAccount";
import { saveAoiSearchHistory } from "@/lib/aoiBookmarksAndMerge";
import { useOfficialCatalogAutoSync } from "./useOfficialCatalogAutoSync";
import { explainActionError, preferCodeExplanation } from "@/shell/api/errorExplanations";
import {
  resolveAccountActionFromError,
  resolveOpticalTaskCreationError,
} from "@/shell/api/opticalCreateError";
import {
  stopAllAvailability,
  stopAllNotification,
  shouldAddStopAllStreamEvent,
} from "@/shell/api/stopAllLogic";
import { taskListSignature } from "@/shell/api/taskListSignature";
import { subscribeChannelsChanged, notifyChannelsChanged } from "@/shell/api/agentChannelsEvents";
import {
  getPreferredActiveResourceId,
  setPreferredActiveResourceId,
} from "@/lib/bridge";
import { getDesktopShellBridge, type LocalPmTilesInfo } from "@/lib/desktopShellBridge";
import {
  humanXyzSourceLabel,
  isGcj02PlannerSource,
  planXyzTileAsyncSubmission,
  requiresNativeGisRuntime,
} from "@/lib/xyzTileSubmitPlanner";
import {
  seedXyzTileProgress,
  subscribeXyzTilePhaseTransition,
} from "@/lib/xyzTileProgressStore";
import type {
  AgentSessionSummary,
  AgentStopAllResult,
  AgentActivityStatus,
  AgentWorkspace,
  UnifiedSearchRequest,
} from "@/lib/generated/v3-contracts";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { sceneRowToSnapshotItem } from "@/shell/api/rowProjection";
import {
  asfFullSceneTaskItemFromScene,
  isNonGeoreferencedChartPreview,
  SWOT_L2_HYDROLOGY_RESOURCE_ID,
} from "@/lib/asfFullSceneTask";
import {
  listSources,
  getSourceViews,
  retireSourceView,
  recordSourceViewBatch,
  searchStart,
  getSearchProgress,
  getBatchPage,
  cancelCatalogSearch,
  createTask,
  previewAllMatchTask,
  createAllMatchTask,
  taskAction,
  createStartupEffect,
  createTaskRowSyncer,
  createTaskOverviewSource,
  taskSnapshotChanged,
  createTaskActionRunner,
  resolveTaskActionErrorText,
  resolveAgentRailNavigation,
  pickAgentSearchedView,
  getFixtureWorkingAoi,
  getFixtureStorageRoot,
  type SourceDescriptor,
  type SourceView,
  type SearchProgress,
  type RowTaskState,
  type RowAction,
  type TypedError,
  type AccountId,
  isFixtureBackend,
  getTasks,
  type ApplicationTask,
  type BatchPageResult,
  getModelChannelReadiness,
  type ModelChannelReadiness,
} from "@/shell/api";
import { isSourceSearchOnly } from "@/shell/api/sourceConditions";
import { UnifiedPoller } from "@/shell/api/poller";
import {
  deliveryFromPage,
  deliveryFromProgress,
  loadingBatchOf,
  RESULT_PAGE_SIZE,
  SEARCH_RESULT_CEILING,
  type BatchDelivery,
} from "@/shell/api/batchDeliveryLogic";
import {
  WorkbenchMap,
  type MapLayerKey,
  type WorkbenchDrawMode,
} from "@/components/WorkbenchMap";
import { ORBIT_LEGEND_LABELS_EN } from "@/shell/api/orbitTerms";
import {
  getTransferEnginePrefs,
  loadTransferEnginePrefsFromDesktop,
} from "@/lib/transferEnginePrefs";
import {
  DEM_CODE_TO_RESOURCE_ID,
  DEM_RESOURCE_ID_TO_CODE,
} from "@/lib/demSources";
import {
  getWorkingAoi,
  setWorkingAoi,
  clearWorkingAoi,
  getDownloadStatus,
  pauseAsfDownload,
  resumeAsfDownload,
  getCredentialStatus,
  pickDirectory,
  planDemDownloadBbox,
  startDemDownload,
  startDemDownloadBbox,
  matchOrbitsDirectory,
  startOrbitDownloadSnapshot,
  runLocalDemConversion,
  getSarDownloadPolicySettings,
  saveSarDownloadPolicySettings,
  getDemTaskSettings,
  saveDemTaskSettings,
  getNetworkSettings,
  saveNetworkSettings,
  enqueueNetworkSettingsMutation,
  getCacheSummary,
  getRuntimeComponents,
  openApplicationTaskOutput,
  queryOpenGeodata,
  submitOpenGeodataDownloadBatch,
  createApplicationAsfFullSceneTask,
  createNisarSubsetTaskFromScenesV2,
  submitNisarSubsetDownloadBatch,
  writeNisarMultiframeManifest,
  isTauriDesktopHost,
  getNisarRemoteSubsetCapability,
  getApplicationEffectiveCapability,
  preflightNisarSubsetBatchV2,
  prepareNisarSubsetBatchV2,
  confirmNisarSubsetBatchTaskV2,
  startNewlyConfirmedTask,
  projectApplicationCoreSnapshot,
  advanceWorkingAoiMutationEpoch,
  captureWorkingAoiMutationEpoch,
  isCancelledWorkingAoiResult,
  searchAdminBoundaries,
  resolveAdminBoundary,
  pickOpenFile,
  previewAoiFile,
  formatBridgeError,
  resizeNativeWindowFromEdge,
  getCdseSessionStatus,
  HLS_L30_SUPPORTED_BANDS,
  HLS_S30_SUPPORTED_BANDS,
  startHlsBandBatchDownload,
  startSentinel2BandDownload,
  startSentinel2BandBatchDownload,
  startSentinel2L1cBandBatchDownload,
  startSentinel2ArchiveDownload,
  startSentinel2ArchiveBatchDownload,
  startLandsatAssetBatchDownload,
  startLandsatBundleBatchDownload,
  startLandsatAssetDownload,
  startLandsatBundleDownload,
  getDesktopOnboardingState,
  setDesktopOnboardingCompleted,
  type SarDownloadPolicySettings,
  type Bbox,
  type SceneRow,
  type Json,
  type AdminBoundary,
} from "@/lib/bridge";
import {
  SENTINEL2_L1C_BANDS,
  SENTINEL2_REFLECTANCE_BANDS,
  normalizeHlsBandKeys,
  normalizeSentinel2BandKeys,
  normalizeSentinel2L1cBandKeys,
  type HlsBandPreset,
  type Sentinel2BandPreset,
} from "@/lib/sentinel2BandSelection";
import { ensureCdseCredentialSession, hasSavedProviderLogin } from "@/lib/providerCredentialSessions";
import { observeOpticalPreparation } from "@/lib/opticalPreparation";

function humanPreparationTitle(resourceId: string): string {
  const trimmed = (resourceId || "").trim();
  if (!trimmed) return translateMessage(getCurrentLocale(), "mapWorkbench.desktop.defaultDownloadTaskTitle");
  const fromCatalog = CATALOG_METADATA_REGISTRY[trimmed]?.name;
  if (fromCatalog) return fromCatalog;
  return canonicalSourceDisplayName(trimmed);
}

type OpticalConfirmationDelivery = {
  kind: "sentinel2_l2a" | "sentinel2_l1c" | "hls";
  deliveryForm: "safe_archive" | "analysis_bands";
  bandKeys: string[];
  bandPreset?: Sentinel2BandPreset | HlsBandPreset;
};

const OPTICAL_BAND_SELECTABLE_RESOURCES = new Set([
  "science.sentinel-2.l2a.v1",
  "science.sentinel-2.l1c.v1",
  "science.hls.l30.v2",
  "science.hls.s30.v2",
]);

function isBandSelectableOpticalResource(resourceId: string): boolean {
  return OPTICAL_BAND_SELECTABLE_RESOURCES.has(resourceId);
}

async function resolveCdseSafeAvailability(): Promise<boolean> {
  try {
    const [creds, session] = await Promise.all([
      getCredentialStatus(),
      getCdseSessionStatus(),
    ]);
    if (session.ok && session.status.authenticated) return true;
    return creds.ok && hasSavedProviderLogin(creds.cdse);
  } catch {
    return false;
  }
}

function parseS1SceneAcquisitionIso(sceneId: string): string {
  const match = /(\d{4})(\d{2})(\d{2})T(\d{2})(\d{2})(\d{2})/i.exec(sceneId);
  if (!match) return "";
  return `${match[1]}-${match[2]}-${match[3]}T${match[4]}:${match[5]}:${match[6]}Z`;
}

function buildLocalSlcCandidateScenes(sceneIds: readonly string[]): SceneRow[] {
  return sceneIds
    .map((raw) => raw.trim())
    .filter((id) => /^S1[ABCD][_-]/i.test(id))
    .map((id) => {
      const platform = /^S1([ABCD])/i.exec(id)?.[1]?.toUpperCase() ?? "A";
      return {
        scene_id: id,
        product_id: id,
        product_key: id,
        platform: `S1${platform}`,
        product_type: "SLC",
        beam_mode: "IW",
        polarization: "",
        acquisition_datetime: parseS1SceneAcquisitionIso(id),
        absolute_orbit: 0,
        relative_orbit: 0,
        path: 0,
        frame: 0,
        orbit_direction: "",
        has_url: false,
      };
    });
}

function isUpstreamDemError(input: unknown): boolean {
  const raw = typeof input === "string"
    ? input
    : JSON.stringify(input ?? "");
  const lower = raw.toLowerCase();
  if (
    lower.includes("invalid_request")
    || lower.includes("storage")
    || lower.includes("output")
    || lower.includes("aoi")
    || raw.includes("目录")
    || raw.includes("路径")
    || raw.includes("范围")
    || raw.includes("参数")
    || raw.includes("为空")
  ) {
    return false;
  }
  return true;
}
import { thumbnailUrlFor } from "@/shell/api/thumbnailLogic";
import { NisarSubsetWorkspace } from "@/components/NisarSubsetWorkspace";
import { NisarSubsetConfirmation } from "@/components/NisarSubsetConfirmation";
import { NisarMultiLevelSubsetModal } from "@/components/desktop/NisarMultiLevelSubsetModal";
import {
  groupSamePassAdjacentFrames,
  resolveCanonicalNisarGranuleId,
} from "@/lib/nisarMultiframe";
import { OpticalAoiClipModal } from "@/components/desktop/OpticalAoiClipModal";
import {
  precheckOpticalAoiCoverage,
  startOpticalDerivedClipOrMosaicTask,
  openPath,
} from "@/lib/bridge";
import {
  classifyOpticalDerivedScene,
  resolveOpticalDerivedSelection,
  type OpticalAoiSceneLike,
} from "@/lib/opticalAoiClipLogic";
import {
  availableNisarSubsetSelectionsForSceneRows,
  availableNisarSubsetSelectionsForScenes,
  commonNisarSubsetSelectionsForSceneRows,
  commonNisarSubsetSelectionsForScenes,
  isNisarRslcProduct,
  type NisarSubsetSelection,
} from "@/lib/nisarSubset";
import {
  createNisarSubsetWorkspaceDraft,
  type NisarSubsetWorkspaceDraft,
  type NisarSubsetWorkspaceRow,
} from "@/lib/nisarSubsetWorkspace";
import { canonicalAdministrativeAoiGeometry } from "@/lib/administrativeAoiGeometry";
import { nisarSubsetSceneSourceFromScene } from "@/lib/nisarSubsetScenes";
import {
  abandonUnstartedNisarSubmission,
  reconcileConfirmedNisarSubmissionBeforeStart,
  verifyNisarSubsetTaskEnteredQueue,
  type NisarSubsetSubmissionOutcome,
  type UnstartedNisarSubmission,
} from "@/lib/nisarSubsetSubmission";
import type {
  DesktopEffectiveCapabilityStatus,
  DesktopJsonObject,
  DesktopNisarConfirmSubsetBatchTaskV2Request,
  DesktopNisarPreparedSubsetBatchV2,
  DesktopNisarRemoteSubsetCapability,
} from "@/lib/desktopShellBridge";
import {
  emitTopToast,
  TopCenterToastHost,
} from "@/components/ui/TopCenterToast";
import { ProgressNotificationHost } from "@/components/ui/ProgressNotification";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { Loader2, KeyRound,
  X,
  ExternalLink,
  PanelLeftOpen,
  AlertCircle,
  AlertTriangle,
  MessageSquare,
  History,
  Map as MapIcon,
  Download as DownloadIcon,
  Settings as SettingsIcon,
  Blocks,
  Box,
  Layers,
} from "lucide-react";
import { InsarCfGridMountPanel } from "./InsarCfGridMountPanel";
import { InsarTimeSeriesDrawer } from "./InsarTimeSeriesDrawer";
import { useCfGridInspection } from "@/lib/useCfGridInspection";
import { listInsarProjects } from "@/shell/api/insarProject";
import { InsarFringesIcon } from "@/components/icons/InsarIcons";
import {
  buildUnifiedSearchRequest,
  buildStorageSavePayload,
  formatStorageSaveError,
} from "@/shell/api/searchRequest";
import {
  sarFilterProfile,
  cleanStaleFilterValues,
  isNisarLogicalResourceId,
  isNisarSBandResourceId,
  resolveEffectiveNumericBounds,
  resolveNisarProductLevel,
} from "@/shell/api/sarFilterProfile";
import { validateConditions } from "@/shell/api/manualConditionsLogic";
import { mergeRowStates } from "@/shell/api/rowStateSync";
import { withCreatePending, withoutCreatePending } from "@/shell/api/creatingFeedback";
import {
  geeCloudAnalyze,
  geeChunkedDownload,
  pushGeeArtifactToMap,
  type GeeArtifactRecord,
} from "@/lib/geeCloudSuiteClient";
import { subscribeExternalMcpMapLayerLoad } from "@/shell/api/acpEventBridge";
import type { GeeSyncedResultsPayload } from "@/components/desktop/GeeCatalogAutocomplete";
import { WORKBENCH_LOCALE_TEXT } from "@/lib/manualWorkbenchLocale";

export type ScientificMode = "sar" | "dem" | "orbit" | "convert" | "burst_safe" | "gee";

export interface DesktopWorkbenchProps {
  dark: boolean;
  onToggleDark: () => void;
}

const SIDEBAR_EXPANDED_KEY = "eostage.shell.sidebarExpanded";
const SIDEBAR_WIDTH_KEY = "eostage.shell.sidebarWidth";
const SHELL_FONT_SIZE_KEY = "eostage.shell.fontSize";
const WORKBENCH_ACTIVE_RESOURCE_KEY = "eostage.workbench.activeResourceId";

function readPersistedWorkbenchResourceId(): string {
  if (typeof window === "undefined") return "science.sentinel-1.standard.v1";
  try {
    const saved = window.localStorage.getItem(WORKBENCH_ACTIVE_RESOURCE_KEY);
    return saved && saved.trim() ? saved.trim() : "science.sentinel-1.standard.v1";
  } catch {
    return "science.sentinel-1.standard.v1";
  }
}

// DEM_RESOURCE_ID_TO_CODE / DEM_CODE_TO_RESOURCE_ID imported from @/lib/demSources

const OPEN_GEODATA_RESOURCE_TO_DATASET: Record<string, string> = {
  "science.esa.worldcover.v1": "esa_worldcover",
  "science.jrc.gsw.v1": "jrc_gsw",
  "science.alos.palsar-mosaic.v1": "alos_palsar_mosaic",
  "science.modis.ndvi.v1": "modis_ndvi",
  "atmospheric.sentinel-5p.l2.v1": "sentinel_5p",
  "science.opera.disp-s1.v1": "opera_disp_s1",
  "science.opera.rtc-s1.v1": "opera_rtc_s1",
  "science.mpc.sentinel-1-rtc.v1": "mpc_s1_rtc",
  "science.aria.s1-gunw.v1": "aria_s1_gunw",
  "science.comet.licsar.v1": "comet_licsar",
  "event.usgs.earthquake.v1": "usgs_earthquake",
  "geodesy.ngl.gnss.v1": "ngl_gnss",
  "geodesy.gem.active-faults.v1": "gem_active_faults",
  "orbit.nisar.oe.v1": "nisar_orbit_oe",
  "orbit.copernicus.pod.v1": "copernicus_pod_orbit",
  "atmospheric.era5.reanalysis.v1": "open_meteo_era5",
  "ionospheric.igs.gim.v1": "ionospheric_ionex",
  "science.gee.catalog.v1": "gee_catalog",
  "science.whu.clcd.v1": "whu_clcd",
  "science.tum.eot20.v1": "tum_eot20",
  "science.gebco.bathymetry-2026.v1": "gebco_2026",
  "science.noaa.etopo-2022.v1": "noaa_etopo_2022",
  "science.nasa.black-marble.v1": "nasa_black_marble",
  "science.nasa.emit.l2a.v1": "nasa_emit",
  "science.nasa.ecostress.l2t.v1": "nasa_ecostress",
  "science.swot.l2-hr.hydrology.v1": "swot_l2_hydrology",
  "science.dlr.enmap.l2a.v1": "dlr_enmap",
  "science.aws.sentinel-1-grd.v1": "aws_sentinel1_grd",
  "science.noaa.aws-weather.v1": "noaa_aws_weather",
  "science.overture.maps.v1": "overture_maps",
  "science.usgs.declass.v1": "usgs_declass",
  "science.isro.eos04.mrs-l2b.v1": "bhoonidhi_eos04_mrs_l2b",
  "science.isro.resourcesat.liss4.v1": "bhoonidhi_resourcesat_liss4",
  "science.isro.irs1a.liss.v1": "bhoonidhi_irs1a_liss",
  "science.isro.eos04.sm.v1": "bhoonidhi_eos04_sm",
};

type DesktopResizeEdge = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";

const DESKTOP_RESIZE_HANDLES: { edge: DesktopResizeEdge; className: string }[] = [
  { edge: "n", className: "left-3 right-3 top-0 h-1.5 cursor-n-resize" },
  { edge: "s", className: "bottom-0 left-3 right-3 h-1.5 cursor-s-resize" },
  { edge: "w", className: "bottom-3 left-0 top-3 w-1.5 cursor-w-resize" },
  { edge: "e", className: "bottom-3 right-0 top-3 w-1.5 cursor-e-resize" },
  { edge: "nw", className: "left-0 top-0 h-3 w-3 cursor-nw-resize" },
  { edge: "ne", className: "right-0 top-0 h-3 w-3 cursor-ne-resize" },
  { edge: "sw", className: "bottom-0 left-0 h-3 w-3 cursor-sw-resize" },
  { edge: "se", className: "bottom-0 right-0 h-3 w-3 cursor-se-resize" },
];

function DesktopWindowResizeHandles() {
  return (
    <>
      {DESKTOP_RESIZE_HANDLES.map((handle) => (
        <div
          key={handle.edge}
          data-testid={`window-resize-handle-${handle.edge}`}
          data-no-drag
          className={cn("absolute z-[1800] bg-transparent", handle.className)}
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            event.preventDefault();
            event.stopPropagation();
            void resizeNativeWindowFromEdge(handle.edge, 0, 0, 0, 0).catch(() => {});
          }}
        />
      ))}
    </>
  );
}

function hasTaskReceipt(value: unknown): boolean {
  if (!value || typeof value !== "object") return false;
  const receipt = value as Record<string, unknown>;
  return typeof receipt.task_id === "string" && receipt.task_id.trim().length > 0
    && typeof receipt.revision === "number" && Number.isSafeInteger(receipt.revision) && receipt.revision >= 0
    && typeof receipt.created === "boolean"
    && typeof receipt.status === "string"
    && ["queued", "running", "paused", "completed", "failed", "cancelled", "interrupted"].includes(receipt.status)
    && (receipt.warning === undefined || receipt.warning === null || typeof receipt.warning === "string");
}

export function DesktopWorkbench({ dark, onToggleDark }: DesktopWorkbenchProps) {
  const { t: translate, locale } = useI18n();
  // 1. 桌面端外壳路由系统 (W5-1a)
  const [route, setRoute] = useState<ShellRoute>(() => {
    const hash = typeof window !== "undefined" ? window.location.hash : "";
    return resolveInitialRoute(hash, readLastRoute(shellStorage));
  });
  const [insarVisited, setInsarVisited] = useState(route === "insar");
  const [insarStagedScenes, setInsarStagedScenes] = useState<SceneRow[]>([]);
  const [insarStagedAllMatching, setInsarStagedAllMatching] = useState(false);
  const [insarStagedDefaultName, setInsarStagedDefaultName] = useState<string | null>(null);
  const [insarFocusTabRequest, setInsarFocusTabRequest] = useState<{
    tab: "compose" | "inversion";
    composeView?: "plan" | "jobs";
    batchName?: string | null;
    nonce: number;
  } | null>(null);

  useEffect(() => {
    if (route === "insar") setInsarVisited(true);
  }, [route]);

  const initialHashSyncedRef = useRef(false);
  useEffect(() => {
    if (typeof window === "undefined" || initialHashSyncedRef.current) return;
    initialHashSyncedRef.current = true;
    const h = initialHashToWrite(window.location.hash, route);
    if (h) window.location.hash = h;
  }, [route]);

  // Idle-prefetch non-initial heavy workbench surfaces after first paint.
  useEffect(() => {
    if (typeof window === "undefined") return;
    let cancelled = false;
    const prefetch = () => {
      if (cancelled) return;
      void importDesktopDownloadDrawer().catch(() => {});
      void importDataSourceCatalogModal().catch(() => {});
      void importAgentHistoryPage().catch(() => {});
      void importPluginsAndSkillsPage().catch(() => {});
      void importDownloadCenterPage().catch(() => {});
    };
    const w = window as Window & {
      requestIdleCallback?: (cb: () => void, opts?: { timeout?: number }) => number;
      cancelIdleCallback?: (id: number) => void;
    };
    if (typeof w.requestIdleCallback === "function") {
      const idleId = w.requestIdleCallback(prefetch, { timeout: 2500 });
      return () => {
        cancelled = true;
        w.cancelIdleCallback?.(idleId);
      };
    }
    const timerId = window.setTimeout(prefetch, 1500);
    return () => {
      cancelled = true;
      window.clearTimeout(timerId);
    };
  }, []);

  const lastNonSettingsRouteRef = React.useRef<ShellRoute>(
    route === "settings" ? "agent" : route
  );

  useEffect(() => {
    if (route !== "settings") {
      lastNonSettingsRouteRef.current = route;
    }
    writeLastRoute(shellStorage, route);
  }, [route]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const handleHashChange = () => {
      const newHash = window.location.hash;
      const parsed = parseShellRoute(newHash);
      if (parsed) {
        setRoute(parsed);
      }
    };
    window.addEventListener("hashchange", handleHashChange);
    return () => window.removeEventListener("hashchange", handleHashChange);
  }, []);

  const navigate = useCallback((targetRoute: ShellRoute) => {
    setRoute(targetRoute);
    if (typeof window !== "undefined") {
      window.location.hash = "#/" + targetRoute;
    }
  }, []);

  const {
    agentOpenSessionId,
    setAgentOpenSessionId,
    agentSessionMemory,
    hasActiveAgentSession,
    setHasActiveAgentSession,
    newChatNonce,
    startNewChat: handleStartNewChat,
    handleActiveSessionChange: handleAgentActiveSessionChange,
  } = useAgentSessionShell(() => navigate("agent"));

  // 宽侧栏展开状态：EOStage Desktop 默认展开 240px 侧栏
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => {
    try {
      const saved = window.localStorage.getItem(SIDEBAR_WIDTH_KEY);
      if (saved) {
        const num = parseInt(saved, 10);
        if (!Number.isNaN(num) && num >= 200 && num <= 360) return num;
      }
    } catch {
      // 忽略
    }
    return 240;
  });

  const readSavedSidebarExpanded = (): boolean => {
    try {
      const saved = window.localStorage.getItem(SIDEBAR_EXPANDED_KEY);
      if (saved === "0") return false;
      if (saved === "1") return true;
    } catch {
      // ignore
    }
    return true;
  };
  const preferredSidebarExpandedRef = useRef<boolean>(readSavedSidebarExpanded());
  // Routes whose workspace needs the full horizontal budget get the 52px icon-only
  // rail on entry: the map workbench and the InSAR processing workbench both stack
  // their own left rail/inspector, so auto-collapsing the shell rail frees ~188px.
  const isAutoCollapsedSidebarRoute = (target: ShellRoute) =>
    target === "workbench" || target === "insar";
  const [sidebarExpanded, setSidebarExpanded] = useState<boolean>(() =>
    isAutoCollapsedSidebarRoute(route) ? false : preferredSidebarExpandedRef.current
  );
  const prevSidebarRouteRef = useRef<ShellRoute>(route);
  const routeRefForSidebar = useRef<ShellRoute>(route);
  routeRefForSidebar.current = route;

  useEffect(() => {
    const prev = prevSidebarRouteRef.current;
    if (prev === route) return;
    prevSidebarRouteRef.current = route;
    if (isAutoCollapsedSidebarRoute(route)) {
      setSidebarExpanded(false);
    } else if (route === "settings") {
      // 设置页左栏承载分组名称（通用设置/模型设置等），进入时确保展开避免 52px 切片遮字
      setSidebarExpanded(true);
    } else if (isAutoCollapsedSidebarRoute(prev) || prev === "settings") {
      setSidebarExpanded(preferredSidebarExpandedRef.current);
    }
  }, [route]);

  const toggleSidebarExpanded = useCallback(() => {
    setSidebarExpanded((prev) => {
      const next = !prev;
      const currentRoute = routeRefForSidebar.current;
      if (
        !isAutoCollapsedSidebarRoute(currentRoute) &&
        currentRoute !== "settings"
      ) {
        preferredSidebarExpandedRef.current = next;
        try {
          window.localStorage.setItem(SIDEBAR_EXPANDED_KEY, next ? "1" : "0");
        } catch {
          // 写入失败只影响下次启动时的默认值
        }
      }
      return next;
    });
  }, []);

  // 外壳基准字号：12–22px 数字输入，记住用户选择；Ctrl + = / - / 0 调整
  const [shellFontSize, setShellFontSize] = useState<number>(() => {
    try {
      const saved = Number(window.localStorage.getItem(SHELL_FONT_SIZE_KEY));
      if (Number.isInteger(saved) && saved >= MIN_SHELL_FONT_SIZE && saved <= MAX_SHELL_FONT_SIZE) return saved;
    } catch {
      // 读取失败用默认值
    }
    return DEFAULT_SHELL_FONT_SIZE;
  });
  const changeShellFontSize = useCallback((px: number) => {
    setShellFontSize(px);
    try {
      window.localStorage.setItem(SHELL_FONT_SIZE_KEY, String(px));
    } catch {
      // 写入失败只影响下次启动时的默认值
    }
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
      let next: number | null = null;
      if (e.key === "=" || e.key === "+") next = Math.min(MAX_SHELL_FONT_SIZE, shellFontSize + 1);
      else if (e.key === "-") next = Math.max(MIN_SHELL_FONT_SIZE, shellFontSize - 1);
      else if (e.key === "0") next = DEFAULT_SHELL_FONT_SIZE;
      if (next === null) return;
      e.preventDefault();
      changeShellFontSize(next);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [shellFontSize, changeShellFontSize]);

  const paletteSessionsRef = useRef<AgentSessionSummary[]>([]);

  const handleOpenSessionFromNav = useCallback(
    (sessionId: string) => {
      setAgentOpenSessionId(sessionId);
      agentSessionMemory.remember(sessionId);
      setHasActiveAgentSession(true);
      activeAgentSessionIdRef.current = sessionId;
      setActiveAgentSessionId(sessionId);
      setAgentSessionWorkspace(peekAgentSessionWorkspaceState(sessionId));
      const matched = paletteSessionsRef.current.find((s) => s.session_id === sessionId);
      if (matched) {
        void syncActiveWorkspaceV2ForSession(matched.workspace_id ?? null);
      }
      if (import.meta.env.DEV && isFixtureBackend()) {
        setAgentPanelOpen(true);
      }
      navigate("agent");
    },
    [setAgentOpenSessionId, agentSessionMemory, setHasActiveAgentSession, navigate]
  );

  const handleRailNavigate = useCallback(
    (targetRoute: ShellRoute) => {
      if (targetRoute === "settings") {
        if (!settingsCategory) {
          setSettingsCategory(readLastSettingsCategory());
        }
        navigate("settings");
        return;
      }
      if (targetRoute === "agent") {
        const currentPageRoute: ShellRoute =
          route === "settings" ? lastNonSettingsRouteRef.current || "agent" : route;
        const navAction = resolveAgentRailNavigation({
          currentPageRoute,
          rememberedSessionId: agentOpenSessionId ?? agentSessionMemory.recall(),
        });
        if (navAction.kind === "stay") {
          if (route === "settings") {
            navigate("agent");
          }
          return;
        }
        navigate("agent");
        return;
      }
      navigate(targetRoute);
    },
    [route, navigate, agentOpenSessionId, agentSessionMemory]
  );

  const handleCloseSettings = useCallback(() => {
    try {
      window.sessionStorage?.removeItem("eostage:companion-credential-notice");
    } catch {
      // ignore storage errors
    }
    setSettingsOpen(false);
    const fallback = lastNonSettingsRouteRef.current || "agent";
    navigate(fallback);
  }, [navigate]);

  const [scientificMode, setScientificMode] = useState<ScientificMode>(() =>
    DEM_RESOURCE_ID_TO_CODE[readPersistedWorkbenchResourceId()] ? "dem" : "sar",
  );
  const [drawerCollapsed, setDrawerCollapsed] = useState(false);

  // 切片 5: DEV 门控的 hash 参数直达助手栏状态
  const [assistantHashMode] = useState<"collapsed" | "expanded" | "cmdk">(() => {
    if (typeof window === "undefined" || !import.meta.env.DEV) return "collapsed";
    const h = window.location.hash;
    if (h.includes("assistant=expanded")) return "expanded";
    if (h.includes("assistant=cmdk")) return "cmdk";
    return "collapsed";
  });

  const [assistantNoChannel] = useState<boolean>(() => {
    if (typeof window === "undefined" || !import.meta.env.DEV) return false;
    return window.location.hash.includes("assistant=nochannel");
  });

  const [channelReadiness, setChannelReadiness] = useState<ModelChannelReadiness>({
    ready: true,
    disabled: false,
    reason_zh: "",
  });

  const refreshChannelReadiness = useCallback(
    async (isMounted?: () => boolean) => {
      try {
        const res = await getModelChannelReadiness();
        if (isMounted && !isMounted()) return;
        if (assistantNoChannel) {
          setChannelReadiness({
            ready: false,
            disabled: true,
            reason_zh: translate("mapWorkbench.desktop.noModelChannel"),
          });
        } else {
          setChannelReadiness(res);
        }
      } catch {
        // Ignore transient readiness probe errors during startup or route transitions.
      }
    },
    [assistantNoChannel],
  );

  useEffect(() => {
    let mounted = true;
    void refreshChannelReadiness(() => mounted);
    return () => {
      mounted = false;
    };
  }, [refreshChannelReadiness]);

  useEffect(() => {
    let mounted = true;
    const unsubscribe = subscribeChannelsChanged(() => {
      void refreshChannelReadiness(() => mounted);
    });
    return () => {
      mounted = false;
      unsubscribe();
    };
  }, [refreshChannelReadiness]);


  // 响应式监听窗口尺寸：920 宽或窄视口自动收起，宽视口自动展开
  useEffect(() => {
    const syncCollapse = () => {
      if (typeof window !== "undefined") {
        setDrawerCollapsed(window.innerWidth <= 1024);
      }
    };
    syncCollapse();
    window.addEventListener("resize", syncCollapse);
    return () => window.removeEventListener("resize", syncCollapse);
  }, []);

  // 2. 空间范围 (AOI) 核心状态
  const [showAdminModal, setShowAdminModal] = useState(false);
  const [aoiErrorResetRevision, setAoiErrorResetRevision] = useState(0);
  const aoiSelectionVersionRef = useRef(0);
  const [runtimeComponentPrompt, setRuntimeComponentPrompt] = useState<{
    open: boolean;
    missingComponents: RequiredRuntimeComponentId[];
    reason: RuntimeComponentPromptReason;
    fallbackActionLabel?: string;
    onFallbackAction?: () => void;
    onInstalledContinue?: () => void | Promise<void>;
  } | null>(null);

  const ensureRuntimeComponentsReady = useCallback(
    async (
      required: readonly RequiredRuntimeComponentId[],
      reason: RuntimeComponentPromptReason,
      options?: {
        fallbackActionLabel?: string;
        onFallbackAction?: () => void;
        onInstalledContinue?: () => void | Promise<void>;
      },
    ): Promise<boolean> => {
      if (required.length === 0) return true;
      if (!isTauriDesktopHost()) return true;
      let report = null;
      try {
        report = await getRuntimeComponents();
      } catch {
        return true;
      }
      if (!report || !Array.isArray(report.components) || report.components.length === 0) {
        return true;
      }
      const missing = findMissingRuntimeComponents(report, required);
      if (missing.length === 0) return true;
      setRuntimeComponentPrompt({
        open: true,
        missingComponents: missing,
        reason,
        fallbackActionLabel: options?.fallbackActionLabel,
        onFallbackAction: options?.onFallbackAction,
        onInstalledContinue: options?.onInstalledContinue,
      });
      return false;
    },
    [],
  );

  const handleOpenRuntimePromptFromTask = useCallback(
    (missing: RequiredRuntimeComponentId[], reason: RuntimeComponentPromptReason) => {
      if (missing.length === 0) return;
      setRuntimeComponentPrompt({
        open: true,
        missingComponents: missing,
        reason,
      });
    },
    [],
  );
  const [eostageAccount, setEostageAccount] = useState<EOStageAccountStatus | null>(null);
  const [eostageLoginOpen, setEostageLoginOpen] = useState(false);
  const [eostageBillingState, setEostageBillingState] = useState<{
    open: boolean;
    tab: BillingModalTab;
  }>({ open: false, tab: "balance" });
  const [latestUpdateResult, setLatestUpdateResult] = useState<AppUpdateCheckResultView | null>(null);
  const [skippedUpdateVersion, setSkippedUpdateVersion] = useState<string | null>(() =>
    readSkippedUpdateVersion()
  );
  const [seenUpdateNotificationVersion, setSeenUpdateNotificationVersion] = useState<
    string | null
  >(() => readSeenUpdateNotificationVersion());
  const [autoCheckEnabled, setAutoCheckEnabled] = useState<boolean>(() =>
    readAutoCheckEnabled()
  );
  const [updateDialogOpen, setUpdateDialogOpen] = useState(false);
  const [dismissedUpdateToastVersion, setDismissedUpdateToastVersion] = useState<string | null>(null);
  const [hasOpenedUpdateDialogForVersion, setHasOpenedUpdateDialogForVersion] = useState<string | null>(null);
  const [updateInstallBusyVersion, setUpdateInstallBusyVersion] = useState<string | null>(null);
  const [updateDownloadProgress, setUpdateDownloadProgress] =
    useState<AppUpdateDownloadProgress | null>(null);
  const [updateExitingForInstall, setUpdateExitingForInstall] = useState(false);
  const [updateInstallStatuses, setUpdateInstallStatuses] = useState<
    Record<string, AppUpdateDialogStatusMessage>
  >({});
  const inFlightUpdateCheckPromiseRef =
    useRef<Promise<CoordinatedUpdateCheckOutcome> | null>(null);
  const consecutiveUpdateFailuresRef = useRef(0);
  const coldStartUpdateCheckDoneRef = useRef(false);
  const updateInstallInFlightRef = useRef(false);
  const updateInstallBusyVersionRef = useRef<string | null>(null);
  const updateInstallAttemptIdRef = useRef<string | null>(null);
  const updateProgressSeqRef = useRef(0);
  const updateDownloadGenRef = useRef(0);
  const autoTriggeredInFlightVersionRef = useRef<string | null>(null);
  const updateDialogOpenRef = useRef(false);
  const updateSectionMountedRef = useRef(true);
  const latestUpdateVersionRef = useRef<string>("");

  useEffect(() => {
    updateInstallBusyVersionRef.current = updateInstallBusyVersion;
  }, [updateInstallBusyVersion]);

  useEffect(() => {
    return subscribeDesktopHostEvent<AppUpdateDownloadProgress>(
      "app-update:download-progress",
      (payload) => {
        if (!updateSectionMountedRef.current || !payload) return;
        const activeVer = updateInstallBusyVersionRef.current;
        const activeAttempt = updateInstallAttemptIdRef.current;
        if (!shouldAcceptUpdateProgressEvent(payload, updateProgressSeqRef.current, activeVer, activeAttempt)) {
          return;
        }
        if (typeof payload.sequence === "number" && payload.sequence > 0) {
          updateProgressSeqRef.current = payload.sequence;
        }
        setUpdateDownloadProgress((prev) => mergeUpdateProgressEvent(prev, payload));
      }
    );
  }, []);

  useEffect(() => {
    latestUpdateVersionRef.current = normalizeVersionTag(
      latestUpdateResult?.latest_version
    );
  }, [latestUpdateResult]);

  useEffect(() => {
    updateDialogOpenRef.current = updateDialogOpen;
  }, [updateDialogOpen]);

  useEffect(() => {
    updateSectionMountedRef.current = true;
    return () => {
      updateSectionMountedRef.current = false;
      inFlightUpdateCheckPromiseRef.current = null;
    };
  }, []);

  useEffect(() => {
    return subscribeAutoUpdatePreferenceChanged(() => {
      setAutoCheckEnabled(readAutoCheckEnabled());
    });
  }, []);

  const cancelAppUpdateInstall = useCallback(
    async (version: string, options?: { silent?: boolean }) => {
      const targetVersion = normalizeVersionTag(version);
      const activeAttemptId = updateInstallAttemptIdRef.current;
      updateDownloadGenRef.current += 1;
      autoTriggeredInFlightVersionRef.current = null;
      updateInstallInFlightRef.current = false;
      updateInstallBusyVersionRef.current = null;
      updateInstallAttemptIdRef.current = null;
      updateProgressSeqRef.current = 0;
      if (updateSectionMountedRef.current) {
        setUpdateInstallBusyVersion(null);
        setUpdateDownloadProgress(null);
        if (!options?.silent && targetVersion) {
          setUpdateInstallStatuses((prev) => ({
            ...prev,
            [targetVersion]: {
              version: targetVersion,
              kind: "info",
              text: translate("shell.appUpdate.downloadCancelled"),
            },
          }));
        } else if (options?.silent && targetVersion) {
          setUpdateInstallStatuses((prev) => {
            if (!(targetVersion in prev)) return prev;
            const next = { ...prev };
            delete next[targetVersion];
            return next;
          });
        }
      }
      try {
        await cancelAppUpdateDownload({
          version,
          attempt_id: activeAttemptId ?? undefined,
        });
      } catch {
        // Non-fatal: generation invalidation already released UI state.
      }
    },
    []
  );

  const startAppUpdateInstall = useCallback(
    async (snapshot: AppUpdateCheckResultView, options?: { isAuto?: boolean }) => {
      const isAuto = Boolean(options?.isAuto);
      const targetVersion = normalizeVersionTag(snapshot.latest_version);
      if (updateInstallInFlightRef.current) {
        if (!isAuto && targetVersion) {
          setUpdateInstallStatuses((prev) => ({
            ...prev,
            [targetVersion]: {
              version: targetVersion,
              kind: "error",
              text: translate("shell.appUpdate.alreadyInProgress"),
            },
          }));
        }
        return;
      }
      if (!canInstallInApp(snapshot)) {
        if (!isAuto) {
          if (snapshot.release_url) {
            void openExternalUrl(snapshot.release_url);
          }
          setUpdateDialogOpen(false);
        }
        return;
      }
      const myGen = ++updateDownloadGenRef.current;
      const attemptId = createUpdateAttemptId();
      updateInstallInFlightRef.current = true;
      updateInstallBusyVersionRef.current = targetVersion || null;
      updateInstallAttemptIdRef.current = attemptId;
      updateProgressSeqRef.current = 0;
      setUpdateInstallBusyVersion(targetVersion || null);
      setUpdateDownloadProgress({
        version: targetVersion,
        attempt_id: attemptId,
        sequence: 0,
        phase: "connecting",
        mirror: snapshot.gitcode_download_url ? "gitcode" : snapshot.github_download_url ? "github" : undefined,
        downloaded_bytes: 0,
        total_bytes: snapshot.installer_size_bytes ?? null,
        bytes_per_second: null,
        speed_bytes_per_sec: null,
      });
      setUpdateInstallStatuses((prev) => {
        if (!targetVersion || !(targetVersion in prev)) return prev;
        const next = { ...prev };
        delete next[targetVersion];
        return next;
      });
      let keepLockedForExit = false;
      try {
        const res = await downloadAndApplyAppUpdate({
          version: snapshot.latest_version!,
          attempt_id: attemptId,
          asset_name: snapshot.installer_asset_name ?? undefined,
          expected_sha256: snapshot.installer_sha256 ?? undefined,
          launch_after_download: true,
        });
        if (!updateSectionMountedRef.current || myGen !== updateDownloadGenRef.current) return;
        const displayedVer = latestUpdateVersionRef.current;
        const statusMatchesDisplayed = !displayedVer || displayedVer === targetVersion;
        if (!res) {
          const failMsg = translate("shell.appUpdate.downloadFailed");
          if (targetVersion) {
            setUpdateInstallStatuses((prev) => ({
              ...prev,
              [targetVersion]: {
                version: targetVersion,
                kind: "error",
                text: failMsg,
              },
            }));
          }
          if ((isAuto || !updateDialogOpenRef.current) && statusMatchesDisplayed) {
            emitTopToast({ tone: "danger", text: failMsg });
          }
          return;
        }
        // Only record auto-triggered completion after verified download/launch succeeds so failures remain retryable.
        if (snapshot.latest_version) {
          writeLastAutoTriggeredVersion(snapshot.latest_version);
        }
        if (res.should_exit) {
          keepLockedForExit = true;
          setUpdateExitingForInstall(true);
        }
        const okMsg = resolveInstallSuccessMessage(res, translate);
        if (targetVersion) {
          setUpdateInstallStatuses((prev) => ({
            ...prev,
            [targetVersion]: {
              version: targetVersion,
              kind: "success",
              text: okMsg,
            },
          }));
        }
        if (!updateDialogOpenRef.current && statusMatchesDisplayed) {
          emitTopToast({ tone: "success", text: okMsg });
        }
      } catch (err) {
        if (!updateSectionMountedRef.current || myGen !== updateDownloadGenRef.current) return;
        const displayedVer = latestUpdateVersionRef.current;
        const statusMatchesDisplayed = !displayedVer || displayedVer === targetVersion;
        if (isUpdateCancelledError(err)) {
          if (targetVersion) {
            setUpdateInstallStatuses((prev) => ({
              ...prev,
              [targetVersion]: {
                version: targetVersion,
                kind: "info",
                text: translate("shell.appUpdate.downloadCancelled"),
              },
            }));
          }
          return;
        }
        const resolvedErr = resolveAppUpdateErrorDisplay(err, translate);
        if (targetVersion) {
          setUpdateInstallStatuses((prev) => ({
            ...prev,
            [targetVersion]: {
              version: targetVersion,
              kind: "error",
              text: resolvedErr.text,
              diagnostic: resolvedErr.diagnostic,
            },
          }));
        }
        if ((isAuto || !updateDialogOpenRef.current) && statusMatchesDisplayed) {
          emitTopToast({ tone: "danger", text: resolvedErr.text });
        }
      } finally {
        if (myGen === updateDownloadGenRef.current) {
          autoTriggeredInFlightVersionRef.current = null;
          if (!keepLockedForExit) {
            updateInstallInFlightRef.current = false;
          }
          updateInstallBusyVersionRef.current = null;
          updateInstallAttemptIdRef.current = null;
          updateProgressSeqRef.current = 0;
          if (updateSectionMountedRef.current) {
            setUpdateInstallBusyVersion(null);
            setUpdateDownloadProgress(null);
          }
        }
      }
    },
    []
  );

  const runCoordinatedUpdateCheck =
    useCallback((): Promise<CoordinatedUpdateCheckOutcome> => {
      if (inFlightUpdateCheckPromiseRef.current) {
        return inFlightUpdateCheckPromiseRef.current;
      }
      let pending: Promise<CoordinatedUpdateCheckOutcome> | null = null;
      pending = (async (): Promise<CoordinatedUpdateCheckOutcome> => {
        try {
          const res = await checkAppUpdate();
          if (!updateSectionMountedRef.current) {
            return { stale: true };
          }
          if (!res) {
            return { stale: false, result: null };
          }
          // Only record the 6-hour cooldown after a definitive release status; never silence checks after offline/transient errors.
          if (shouldRecordUpdateCheckCooldown(res.status)) {
            consecutiveUpdateFailuresRef.current = 0;
            writeLastUpdateCheckAt(Date.now());
            latestUpdateVersionRef.current = normalizeVersionTag(res.latest_version);
            setLatestUpdateResult(res);
          } else {
            consecutiveUpdateFailuresRef.current += 1;
          }
          const normVersion = normalizeVersionTag(res.latest_version);
          if (!updateDialogOpenRef.current) {
            setUpdateInstallStatuses((prev) => {
              if (!res.has_update || !normVersion) {
                return Object.keys(prev).length === 0 ? prev : {};
              }
              const kept = prev[normVersion];
              return kept ? { [normVersion]: kept } : {};
            });
          }
          if (
            res.has_update &&
            res.latest_version &&
            normVersion &&
            !updateInstallInFlightRef.current &&
            !updateDialogOpenRef.current &&
            readAutoUpdateEnabled() &&
            !isVersionSkipped(res.latest_version, readSkippedUpdateVersion()) &&
            canInstallInApp(res) &&
            readLastAutoTriggeredVersion() !== normVersion &&
            autoTriggeredInFlightVersionRef.current !== normVersion
          ) {
            autoTriggeredInFlightVersionRef.current = normVersion;
            void startAppUpdateInstall(res, { isAuto: true });
          }
          return { stale: false, result: res };
        } catch (err) {
          consecutiveUpdateFailuresRef.current += 1;
          throw err;
        } finally {
          if (inFlightUpdateCheckPromiseRef.current === pending) {
            inFlightUpdateCheckPromiseRef.current = null;
          }
        }
      })();
      inFlightUpdateCheckPromiseRef.current = pending;
      return pending;
    }, [startAppUpdateInstall]);

  const availableTitlebarUpdate = useMemo(() => {
    if (!latestUpdateResult?.has_update || !latestUpdateResult.latest_version) {
      return null;
    }
    if (isVersionSkipped(latestUpdateResult.latest_version, skippedUpdateVersion)) {
      return null;
    }
    return latestUpdateResult;
  }, [latestUpdateResult, skippedUpdateVersion]);

  const availableUpdateNormVersion = useMemo(
    () => normalizeVersionTag(availableTitlebarUpdate?.latest_version),
    [availableTitlebarUpdate?.latest_version]
  );

  useEffect(() => {
    if (updateDialogOpen && availableUpdateNormVersion) {
      setHasOpenedUpdateDialogForVersion(availableUpdateNormVersion);
    }
  }, [updateDialogOpen, availableUpdateNormVersion]);

  const hasUnreadUpdateNotice = useMemo(() => {
    if (!availableTitlebarUpdate?.has_update || !availableTitlebarUpdate.latest_version) {
      return false;
    }
    return (
      normalizeVersionTag(availableTitlebarUpdate.latest_version) !==
      normalizeVersionTag(seenUpdateNotificationVersion)
    );
  }, [availableTitlebarUpdate, seenUpdateNotificationVersion]);

  const markUpdateNotificationRead = useCallback((version?: string | null) => {
    const norm = normalizeVersionTag(version ?? latestUpdateVersionRef.current);
    if (!norm) return;
    setSeenUpdateNotificationVersion(norm);
    writeSeenUpdateNotificationVersion(norm);
  }, []);

  useEffect(() => {
    // Auto-check (notify only) is enabled by default; silent auto-download remains opt-in via autoDownloadInstall.
    if (
      isFixtureBackend() ||
      typeof window === "undefined" ||
      !autoCheckEnabled
    ) {
      return;
    }
    let cancelled = false;
    let nextTimer: number | null = null;

    const clearScheduledTimer = () => {
      if (nextTimer !== null) {
        window.clearTimeout(nextTimer);
        nextTimer = null;
      }
    };

    const scheduleNextTimer = (minDelayMs: number) => {
      if (cancelled) return;
      clearScheduledTimer();
      const delayMs = computeNextUpdateCheckDelayMs(
        Date.now(),
        readLastUpdateCheckAt(),
        consecutiveUpdateFailuresRef.current,
        minDelayMs
      );
      nextTimer = window.setTimeout(() => {
        nextTimer = null;
        void runBackgroundCheck(false);
      }, delayMs);
    };

    const runBackgroundCheck = async (bypassCooldown = false) => {
      if (cancelled) return;
      if (!bypassCooldown && !shouldRunPeriodicUpdateCheck(Date.now(), readLastUpdateCheckAt())) {
        scheduleNextTimer(UPDATE_CHECK_STARTUP_DELAY_MS);
        return;
      }
      try {
        await runCoordinatedUpdateCheck();
      } catch {
        // Error counter already incremented in runCoordinatedUpdateCheck
      } finally {
        if (!cancelled) {
          scheduleNextTimer(UPDATE_CHECK_STARTUP_DELAY_MS);
        }
      }
    };

    const triggerIfDue = () => {
      if (cancelled || inFlightUpdateCheckPromiseRef.current) return;
      if (!shouldRunPeriodicUpdateCheck(Date.now(), readLastUpdateCheckAt())) {
        return;
      }
      clearScheduledTimer();
      void runBackgroundCheck(false);
    };

    const onOnline = () => {
      consecutiveUpdateFailuresRef.current = 0;
      triggerIfDue();
    };

    // On desktop cold start (once per process/window mount), run one background check after
    // UPDATE_CHECK_STARTUP_DELAY_MS even if lastUpdateCheckAt is inside the 6-hour cooldown,
    // while preserving the 6-hour cooldown for subsequent focus and periodic timer checks.
    if (!coldStartUpdateCheckDoneRef.current) {
      nextTimer = window.setTimeout(() => {
        nextTimer = null;
        coldStartUpdateCheckDoneRef.current = true;
        void runBackgroundCheck(true);
      }, UPDATE_CHECK_STARTUP_DELAY_MS);
    } else {
      scheduleNextTimer(UPDATE_CHECK_STARTUP_DELAY_MS);
    }
    window.addEventListener("focus", triggerIfDue);
    window.addEventListener("online", onOnline);
    return () => {
      cancelled = true;
      clearScheduledTimer();
      window.removeEventListener("focus", triggerIfDue);
      window.removeEventListener("online", onOnline);
    };
  }, [autoCheckEnabled, runCoordinatedUpdateCheck]);

  const { sync: syncOfficialModels, reset: resetOfficialModelSync } = useOfficialCatalogAutoSync();
  const refreshingAccountRef = useRef(false);
  const accountSectionMountedRef = useRef(true);

  useEffect(() => {
    accountSectionMountedRef.current = true;
    let active = true;
    const syncAccount = async (refresh = false) => {
      try {
        const st = await eostageAccountStatus(refresh);
        if (!active) return;
        setEostageAccount(st);
      } catch {
        // Account status is optional; the public model catalog must still sync.
      }
      await syncOfficialModels().catch(() => {
        /* non-blocking startup model sync; the next trigger retries */
      });
      // Native 401 recovery reports logged_out rather than session_expired;
      // both transitions invalidate cached channel key_ready state.
      if (active) notifyChannelsChanged();
    };
    void syncAccount(false);
    const timer = window.setTimeout(() => void syncAccount(true), 1200);
    const unsub = subscribeEOStageAccountChanged(() => {
      void syncAccount(true);
    });
    const onOpenLogin = () => setEostageLoginOpen(true);
    const onOpenBilling = (ev: Event) => {
      const detail = (ev as CustomEvent<{ tab?: BillingModalTab }>).detail;
      setEostageBillingState({ open: true, tab: detail?.tab ?? "balance" });
    };
    const onOpenNetworkSettings = () => {
      setSettingsCategory("network_proxy");
      navigate("settings");
    };
    window.addEventListener("eostage:open-eostage-login", onOpenLogin);
    window.addEventListener("eostage:open-eostage-billing", onOpenBilling);
    window.addEventListener("eostage:open-network-settings", onOpenNetworkSettings);
    return () => {
      active = false;
      accountSectionMountedRef.current = false;
      window.clearTimeout(timer);
      unsub();
      window.removeEventListener("eostage:open-eostage-login", onOpenLogin);
      window.removeEventListener("eostage:open-eostage-billing", onOpenBilling);
      window.removeEventListener("eostage:open-network-settings", onOpenNetworkSettings);
    };
  }, [syncOfficialModels]);
  const [workingAoi, setWorkingAoiState] = useState<Bbox | null>(null);
  const [workingGeometry, setWorkingGeometry] = useState<Record<string, unknown> | null>(null);
  const [aoiLabel, setAoiLabel] = useState<string>(() => translate("mapWorkbench.desktop.globalView"));
  const [drawMode, setDrawMode] = useState<WorkbenchDrawMode>("rect");
  const [drawActive, setDrawActive] = useState<boolean>(false);
  const [mapLayerKey, setMapLayerKey] = useState<MapLayerKey>("arcgisSatellite");
  const [mapGlobeMode, setMapGlobeMode] = useState<boolean>(false);
  const [mapTerrainEnabled, setMapTerrainEnabled] = useState<boolean>(true);
  const [mapPlaceLabelMode, setMapPlaceLabelMode] = useState<PlaceLabelMode>(() =>
    recommendedPlaceLabelModeForBasemap("arcgisSatellite"),
  );
  const prevMapLayerKeyRef = useRef<MapLayerKey>(mapLayerKey);
  useEffect(() => {
    const prevKey = prevMapLayerKeyRef.current;
    if (prevKey === mapLayerKey) return;
    prevMapLayerKeyRef.current = mapLayerKey;
    setMapPlaceLabelMode((prevMode) => {
      if (prevMode === "off") return prevMode;
      const prevRec = recommendedPlaceLabelModeForBasemap(prevKey);
      const nextRec = recommendedPlaceLabelModeForBasemap(mapLayerKey);
      if (
        nextRec !== prevRec &&
        (prevMode === prevRec || (nextRec !== "image" && prevMode === "image"))
      ) {
        return nextRec;
      }
      return prevMode;
    });
  }, [mapLayerKey]);
  const [mapWorldBoundaryEnabled, setMapWorldBoundaryEnabled] = useState<boolean>(false);
  const [taskWarning, setTaskWarning] = useState<string | null>(null);
  const [manualPanelToggles, setManualPanelToggles] = useState<WorkbenchPanelToggles | null>(null);
  const [agentPanelOpen, setAgentPanelOpen] = useState<boolean>(() => {
    if (typeof window !== "undefined" && import.meta.env.DEV) {
      return window.location.search.includes("panel=open") || window.location.hash.includes("panel=open");
    }
    return false;
  });

  // 窄窗口 (<1040px) 打开 Agent 分栏地图/结果面板时，自动收起左侧栏以免挤压正文或表格；退出分栏/拓宽视口时恢复偏好
  const wasCompactAgentSplitRef = useRef<boolean>(false);
  useEffect(() => {
    if (typeof window === "undefined") return;
    const syncCompactAgentSidebar = () => {
      const compact = route === "agent" && agentPanelOpen && window.innerWidth < 1040;
      if (compact && !wasCompactAgentSplitRef.current) {
        wasCompactAgentSplitRef.current = true;
        setSidebarExpanded(false);
      } else if (!compact && wasCompactAgentSplitRef.current) {
        wasCompactAgentSplitRef.current = false;
        if (!isAutoCollapsedSidebarRoute(route)) {
          setSidebarExpanded(route === "settings" ? true : preferredSidebarExpandedRef.current);
        }
      }
    };
    syncCompactAgentSidebar();
    window.addEventListener("resize", syncCompactAgentSidebar);
    return () => window.removeEventListener("resize", syncCompactAgentSidebar);
  }, [route, agentPanelOpen]);

  // 3. C1 契约数据源身份与多源视图 (注册表 ID 作为唯一身份)
  const [activeResourceId, setActiveResourceId] = useState<string>(() =>
    readPersistedWorkbenchResourceId(),
  );
  const activeResourceIdRef = useRef(activeResourceId);
  activeResourceIdRef.current = activeResourceId;
  const startupTargetResourceIdRef = useRef<string>(readPersistedWorkbenchResourceId());
  const lastImageResourceIdRef = useRef<string>("science.sentinel-1.standard.v1");
  const [availableSources, setAvailableSources] = useState<SourceDescriptor[]>([]);
  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      window.localStorage.setItem(WORKBENCH_ACTIVE_RESOURCE_KEY, activeResourceId);
    } catch {
      // Ignore storage write errors in restricted environments.
    }
    void setPreferredActiveResourceId(activeResourceId).catch(() => {});
  }, [activeResourceId]);
  useEffect(() => {
    if (availableSources.length === 0) return;
    const registeredIds = new Set<string>([
      ...availableSources.map((s) => s.resource_id),
      ...Object.keys(CATALOG_METADATA_REGISTRY),
      ...Object.keys(DEM_RESOURCE_ID_TO_CODE),
    ]);
    if (registeredIds.has(activeResourceId)) return;
    const normalized = normalizeReverseSyncResourceId(
      activeResourceId,
      scenesRef.current,
      registeredIds
    );
    const inferredFromScenes =
      scenesRef.current.length > 0
        ? normalizeReverseSyncResourceId(null, scenesRef.current, registeredIds)
        : null;
    if (normalized && (registeredIds.has(normalized) || isNisarLogicalResourceId(normalized))) {
      if (normalized === activeResourceId) return;
      activeResourceIdRef.current = normalized;
      setActiveResourceId(normalized);
      setSensor(normalized);
      if (normalized === "science.sentinel-1.standard.v1") {
        setProductType("SLC");
        setScientificMode("sar");
      } else if (isNisarLogicalResourceId(normalized)) {
        setScientificMode("sar");
      }
      return;
    }
    // Never silently rewrite an active view displaying non-Sentinel-1 scenes back to Sentinel-1.
    if (inferredFromScenes && inferredFromScenes !== "science.sentinel-1.standard.v1") {
      return;
    }
    const fallbackId = "science.sentinel-1.standard.v1";
    activeResourceIdRef.current = fallbackId;
    setActiveResourceId(fallbackId);
    setSensor(fallbackId);
    setProductType("SLC");
    setScientificMode("sar");
  }, [availableSources, activeResourceId]);
  const [sourceViews, setSourceViews] = useState<SourceView[]>([]);
  const sourceViewsRef = useRef<SourceView[]>([]);
  const sourceViewReadRevisionRef = useRef<number>(0);
  const settlementActiveReqRef = useRef<string | null>(null);
  const startupSourceViewRevisionRef = useRef<number>(0);
  const agentKnownSourceViewsRef = useRef<SourceView[]>([]);
  const agentKnownSourceViewsInitializedRef = useRef(false);
  useEffect(() => {
    let cancelled = false;
    void getSourceViews()
      .then((views) => {
        if (!cancelled && !agentKnownSourceViewsInitializedRef.current) {
          agentKnownSourceViewsRef.current = views;
          agentKnownSourceViewsInitializedRef.current = true;
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);
  const clearedSourceBatchesRef = useRef<Map<string, string>>(new Map());
  const suppressedAoiOnlyResourcesRef = useRef<Set<string>>(new Set());
  const filterVisibleSourceViews = useCallback((views: SourceView[]): SourceView[] => {
    const cleared = clearedSourceBatchesRef.current;
    const suppressed = suppressedAoiOnlyResourcesRef.current;
    if (cleared.size === 0 && suppressed.size === 0) return views;
    return views.filter((view) => {
      if (!view.batch_id) return true;
      if (suppressed.has(view.resource_id)) return false;
      const clearedKey = cleared.get(view.resource_id);
      if (!clearedKey) return true;
      return clearedKey !== `${view.batch_id}:${view.revision ?? 0}`;
    });
  }, []);
  useEffect(() => {
    sourceViewsRef.current = sourceViews;
  }, [sourceViews]);
  const [searchProgress, setSearchProgress] = useState<SearchProgress | null>(null);
  const [rowStates, setRowStates] = useState<Map<string, RowTaskState>>(new Map());
  const [pendingRetryAction, setPendingRetryAction] = useState<
    | {
        batchId: string;
        revision: number;
        itemIds: string[];
        outputRoot: string;
        concurrency: number;
        layout: DownloadAcquisitionDraft["layout"];
        scope: "row" | "checked" | "all_matching";
        excludedItemIds?: string[];
        selectionDigest?: string;
        admissibleCount?: number;
        generation: number;
        includePreciseOrbit?: boolean;
        includeDem?: boolean;
        demConvertToWgs84Ellipsoid?: boolean;
        demExportSarscape?: boolean;
        demExtentMode?: CompanionState["extentMode"];
        demTargetAoi?: Bbox | null;
        demScenesSnapshot?: SceneRow[];
        includeGacos?: boolean;
        gacosExtentMode?: CompanionState["extentMode"];
        gacosScenesSnapshot?: SceneRow[];
        gacosStudyAreaName?: string;
        gacosStudyAreaGeometry?: Record<string, unknown> | null;
        gacosStudyAreaBbox?: Bbox | null;
        overrideResourceId?: string | null;
        opticalDelivery?: OpticalConfirmationDelivery;
        reacquireRequested?: boolean;
      }
    | null
  >(null);
  const [inlineLoginError, setInlineLoginError] = useState<TypedError | null>(() => {
    if (typeof window === "undefined" || !import.meta.env.DEV) return null;
    if (window.location.hash.includes("needs-account") || window.location.hash.includes("inplace-login")) {
      return {
        code: "LOGIN_REQUIRED",
        message_zh: translate("mapWorkbench.desktop.earthdataRequired"),
        retryable: true,
        needs_account: "earthdata",
        needs_user_confirmation: false,
      };
    }
    return null;
  });

  // 4. 科学检索参数
  const [sensor, setSensor] = useState<string>(() => readPersistedWorkbenchResourceId());
  const [productType, setProductType] = useState<string>(() =>
    readPersistedWorkbenchResourceId() === "science.sentinel-1.standard.v1" ? "SLC" : "",
  );
  const [startDate, setStartDate] = useState<string>(() => {
    const modern = defaultRecentDateRange();
    return resolveDateWindowOnResourceSwitch({
      prevResourceId: "science.sentinel-1.standard.v1",
      nextResourceId: readPersistedWorkbenchResourceId(),
      current: modern,
      savedPreHistorical: null,
      fallbackModern: modern,
    }).next.start;
  });
  const [endDate, setEndDate] = useState<string>(() => {
    const modern = defaultRecentDateRange();
    return resolveDateWindowOnResourceSwitch({
      prevResourceId: "science.sentinel-1.standard.v1",
      nextResourceId: readPersistedWorkbenchResourceId(),
      current: modern,
      savedPreHistorical: null,
      fallbackModern: modern,
    }).next.end;
  });
  const startDateRef = useRef<string>(startDate);
  const endDateRef = useRef<string>(endDate);
  startDateRef.current = startDate;
  endDateRef.current = endDate;
  const preHistoricalDateRangeRef = useRef<DateRange | null>(
    resolveDateWindowOnResourceSwitch({
      prevResourceId: "science.sentinel-1.standard.v1",
      nextResourceId: readPersistedWorkbenchResourceId(),
      current: defaultRecentDateRange(),
      savedPreHistorical: null,
      fallbackModern: defaultRecentDateRange(),
    }).nextSavedPreHistorical,
  );
  const agentTimeRange = useMemo(() => ({ start: startDate, end: endDate }), [startDate, endDate]);
  const agentSourceNames = useMemo(
    () =>
      Object.fromEntries(
        availableSources.map((d) => [d.resource_id, localizedSourceDisplayName(d.resource_id, locale) || d.display_name_zh])
      ),
    [availableSources, locale]
  );
  const [orbitDirection, setOrbitDirection] = useState<"all" | "ascending" | "descending">("all");
  const [relativeOrbit, setRelativeOrbit] = useState<string>("");
  const [path, setPath] = useState<string>("");
  const [frame, setFrame] = useState<string>("");
  const [platforms, setPlatforms] = useState<string[]>([]);
  const [polarizations, setPolarizations] = useState<string[]>([]);
  const [beamModes, setBeamModes] = useState<string[]>([]);
  const [lookDirection, setLookDirection] = useState<string | null>(null);
  const [_burstStrategy, setBurstStrategy] = useState<"all" | "primary">("all");

  // 模式专属扩展状态 (A3: 仅保留真实命令使用的状态)
  const [demSource, setDemSource] = useState<string>(
    () => DEM_RESOURCE_ID_TO_CODE[readPersistedWorkbenchResourceId()] || "COP30",
  );
  const [autoConvertEllipsoid, setAutoConvertEllipsoid] = useState<boolean>(() => {
    const id = readPersistedWorkbenchResourceId();
    return DEM_RESOURCE_ID_TO_CODE[id]
      ? !id.includes("ellipsoidal") && id !== "dem.nisar-dem.v1"
      : true;
  });
  const [exportSarscape, setExportSarscape] = useState<boolean>(true);
  const [orbitSourceType, setOrbitSourceType] = useState<"current" | "local">("current");
  const [localSlcPath, setLocalSlcPath] = useState<string>("");
  const [localDemPath, setLocalDemPath] = useState<string>("");
  const [inlineToolResult, setInlineToolResult] = useState<{ ok: boolean; message: string } | null>(null);

  // 光学数据源 draft 状态按 source_id 隔离维护（切换恢复，重置清空）
  const [opticalDrafts, setOpticalDrafts] = useState<Record<string, SearchFilterDraft>>({});
  const opticalDraftsRef = useRef(opticalDrafts);
  opticalDraftsRef.current = opticalDrafts;
  const handleOpticalDraftChange = useCallback((draft: SearchFilterDraft) => {
    setOpticalDrafts((prev) => ({
      ...prev,
      [activeResourceId]: draft,
    }));
  }, [activeResourceId]);

  // 5. 候选场景集
  const [searching, setSearchingState] = useState(false);
  const searchingRef = useRef(false);
  const setSearching = useCallback((next: boolean) => {
    searchingRef.current = next;
    setSearchingState(next);
  }, []);
  const [searchError, setSearchErrorState] = useState<string | null>(null);
  const [searchErrorCode, setSearchErrorCode] = useState<string | null>(null);
  const setSearchError = useCallback((next: string | null, code?: string | null) => {
    setSearchErrorState(next);
    setSearchErrorCode(next ? (code ?? null) : null);
  }, []);
  const [failoverBanner, setFailoverBanner] = useState<{
    datasetKey: string;
    message: string;
    options: { provider: string; label: string }[];
  } | null>(null);
  const [geodataRasterOverlay, setGeodataRasterOverlay] =
    useState<GeodataRasterOverlaySpec | null>(null);
  const [waybackPreviewOverlay, setWaybackPreviewOverlay] =
    useState<GeodataRasterOverlaySpec | null>(null);
  const [waybackPreviewActive, setWaybackPreviewActive] = useState<boolean>(false);
  const waybackVersionsCacheRef = useRef<readonly WaybackVersion[]>([]);
  const lastWaybackPeriodSigRef = useRef<string>("");
  const [activeLocalPmTiles, setActiveLocalPmTiles] =
    useState<LocalPmTilesInfo | null>(null);
  const localPmTilesGenRef = useRef(0);
  const applyActiveLocalPmTiles = useCallback((next: LocalPmTilesInfo | null) => {
    localPmTilesGenRef.current += 1;
    setActiveLocalPmTiles(next);
  }, []);
  const [insarMapOverlay, setInsarMapOverlay] = useState<InsarMapOverlayLayer | null>(null);
  const [insarMapInspectMode, setInsarMapInspectMode] = useState<InsarMapInspectMode>("off");
  const [insarMapPixelData, setInsarMapPixelData] = useState<MintpyPixelData | null>(null);
  const [insarMapDinsarPixelData, setInsarMapDinsarPixelData] =
    useState<Hyp3DinsarPixelQueryResult | null>(null);
  const insarMapDinsarPixelRef = useRef<Hyp3DinsarPixelQueryResult | null>(null);
  insarMapDinsarPixelRef.current = insarMapDinsarPixelData;
  const [insarMapQueryingPixel, setInsarMapQueryingPixel] = useState<boolean>(false);
  const [insarMapInspectError, setInsarMapInspectError] = useState<string | null>(null);
  const [insarMapCompareRefLalo, setInsarMapCompareRefLalo] = useState<string | null>(null);
  const [insarMapFitModel, setInsarMapFitModel] = useState<"linear" | "linear_seasonal">("linear");
  const [insarMapApplyingRef, setInsarMapApplyingRef] = useState<boolean>(false);
  const [insarMapFocusRequest, setInsarMapFocusRequest] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const [insarMapStageNonce, setInsarMapStageNonce] = useState(0);
  const [cfGridPanelOpen, setCfGridPanelOpen] = useState(false);
  const insarMapGenTrackerRef = useRef(createInsarMapGenerationTracker());
  const insarMapDisplayGenRef = useRef(0);
  const insarMapOverlayActiveIdRef = useRef<string | null>(null);
  const insarMapOverlayRegisteredRef = useRef<boolean>(false);
  const insarMapDisplayDebounceRef = useRef<{
    timer: ReturnType<typeof setTimeout>;
    flushCancel: () => void;
  } | null>(null);
  const cancelInsarMapDisplayDebounce = useCallback(() => {
    const pending = insarMapDisplayDebounceRef.current;
    if (pending) {
      insarMapDisplayDebounceRef.current = null;
      clearTimeout(pending.timer);
      pending.flushCancel();
    }
  }, []);
  const requestedMapDisplayRef = useRef<{
    colormap: InsarVelocityColormap;
    minSpatialCoh: number;
    maxVelocityStdMmYr: number;
    vabsOverrideMmYr: number | null;
    stretchMode: InsarStretchMode;
    vminOverrideMmYr: number | null;
    vmaxOverrideMmYr: number | null;
  } | null>(null);
  useEffect(() => {
    return () => {
      cancelInsarMapDisplayDebounce();
      insarMapDisplayGenRef.current += 1;
      insarMapOverlayActiveIdRef.current = null;
      requestedMapDisplayRef.current = null;
    };
  }, [cancelInsarMapDisplayDebounce]);
  const [toolOptionsNonce, setToolOptionsNonce] = useState(0);
  const xyzTileCoverageBbox = useMemo(() => {
    if (activeResourceId !== "auxiliary.xyz-tiles.v1" || !workingAoi) return null;
    const opts = getWorkbenchToolOptions();
    const isWayback = opts.xyzTileSource === "esri_wayback";
    const xyzDraft = opticalDrafts["auxiliary.xyz-tiles.v1"] as
      | (SearchFilterDraft & { xyz_zooms?: unknown; xyz_zoom?: unknown })
      | undefined;
    const rawDraftZooms = xyzDraft?.xyz_zooms;
    const rawDraftSingle = Number(xyzDraft?.xyz_zoom);
    let zooms: number[];
    if (Array.isArray(rawDraftZooms)) {
      zooms = rawDraftZooms
        .map((z) => Math.round(Number(z)))
        .filter((z) => Number.isFinite(z));
    } else if (Number.isFinite(rawDraftSingle) && rawDraftSingle >= 1) {
      zooms = [Math.round(rawDraftSingle)];
    } else if (Array.isArray(opts.xyzTileZooms)) {
      zooms = opts.xyzTileZooms
        .map((z) => Math.round(Number(z)))
        .filter((z) => Number.isFinite(z));
    } else if (typeof opts.xyzTileZoom === "number" && Number.isFinite(opts.xyzTileZoom)) {
      zooms = [Math.round(opts.xyzTileZoom)];
    } else {
      zooms = [];
    }
    return (
      computeXyzTileCoverageBbox(workingAoi, zooms, {
        source: opts.xyzTileSource,
        maxZoomOverride: isWayback ? opts.xyzWaybackProbedMaxZoom : undefined,
        aoiGeometry: workingGeometry,
        clipToAoi: opts.xyzTileClipToAoi,
      })?.bbox ?? null
    );
  }, [activeResourceId, workingAoi, workingGeometry, opticalDrafts, toolOptionsNonce]);
  useEffect(() => {
    let prevSource = getWorkbenchToolOptions().xyzTileSource;
    return subscribeWorkbenchToolOptions(() => {
      const snap = getWorkbenchToolOptions();
      setToolOptionsNonce((n) => n + 1);
      if (snap.xyzTileSource !== prevSource) {
        localPmTilesGenRef.current += 1;
        if (activeResourceIdRef.current === "auxiliary.xyz-tiles.v1") {
          sourceSwitchGenerationRef.current += 1;
          geodataResultVersionRef.current += 1;
          searchRunTokenRef.current += 1;
          searchingRef.current = false;
          setSearching(false);
          setActiveLocalPmTiles(null);
          setGeodataRasterOverlay(null);
        }
      }
      if (snap.xyzTileSource !== "esri_wayback") {
        setWaybackPreviewActive(false);
        setWaybackPreviewOverlay(null);
        lastWaybackPeriodSigRef.current = "";
        if (
          nonBatchScenesActiveRef.current &&
          scenesRef.current.some((s) => s.scene_id.startsWith("wayback::"))
        ) {
          setNonBatchScenesActive(false);
          checkedScenesRef.current.clear();
          setScenes([]);
          setBatchTotalCount(0);
          setCheckedSceneIds(new Set());
          setSelectedSceneId(null);
        }
      } else {
        // 切换回 esri_wayback 时先清除之前其他底图（如 arcgis_satellite）残留的场景与预览
        if (prevSource !== "esri_wayback") {
          setGeodataRasterOverlay(null);
          if (
            scenesRef.current.length > 0 &&
            !scenesRef.current.some((s) => s.scene_id.startsWith("wayback::"))
          ) {
            setNonBatchScenesActive(false);
            checkedScenesRef.current.clear();
            setScenes([]);
            setBatchTotalCount(0);
            setCheckedSceneIds(new Set());
            setSelectedSceneId(null);
          }
        }
        // 双向同步：若从左栏清空期次或下拉切换了 xyzWaybackSelectedPeriods，实时回映至右侧勾选框
        if (activeResourceIdRef.current === "auxiliary.xyz-tiles.v1") {
          const nextSig = snap.xyzWaybackSelectedPeriods.map((p) => p.releaseNum).join(",");
          if (nextSig !== lastWaybackPeriodSigRef.current) {
            lastWaybackPeriodSigRef.current = nextSig;
            const nextChecked = new Set<string>();
            checkedScenesRef.current.clear();
            const byId = new Map(scenesRef.current.map((sc) => [sc.scene_id, sc]));
            for (const p of snap.xyzWaybackSelectedPeriods) {
              const sid = `wayback::${p.releaseNum}`;
              const match = byId.get(sid);
              if (match) {
                nextChecked.add(sid);
                checkedScenesRef.current.set(sid, match);
              }
            }
            setCheckedSceneIds(nextChecked);
          }
        }
      }
      prevSource = snap.xyzTileSource;
    });
  }, []);
  useEffect(() => {
    if (activeResourceId !== "auxiliary.xyz-tiles.v1") {
      setWaybackPreviewActive(false);
      setWaybackPreviewOverlay(null);
      lastWaybackPeriodSigRef.current = "";
      return;
    }
    const snap = getWorkbenchToolOptions();
    if (snap.xyzTileSource !== "esri_wayback" || !waybackPreviewActive || !isValidWaybackVersionId(snap.xyzWaybackVersionId)) {
      setWaybackPreviewOverlay((prev) => (prev === null ? prev : null));
      return;
    }
    const vid = snap.xyzWaybackVersionId;
    const ver = waybackVersionsCacheRef.current.find((v) => v.release_num === vid);
    const nextOverlay: GeodataRasterOverlaySpec = {
      id: `wayback-preview-${vid}`,
      label: ver ? `Esri Wayback ${ver.release_date || vid} (#${vid})` : `Esri Wayback #${vid}`,
      tileUrlTemplate: waybackTileUrlTemplate(vid),
      bbox: workingAoi,
      attribution: "Esri World Imagery Wayback",
      maxZoom: snap.xyzWaybackProbedMaxZoom ?? 20,
    };
    setWaybackPreviewOverlay((prev) => {
      if (
        prev &&
        prev.id === nextOverlay.id &&
        prev.tileUrlTemplate === nextOverlay.tileUrlTemplate &&
        prev.maxZoom === nextOverlay.maxZoom &&
        prev.bbox?.west === nextOverlay.bbox?.west &&
        prev.bbox?.south === nextOverlay.bbox?.south &&
        prev.bbox?.east === nextOverlay.bbox?.east &&
        prev.bbox?.north === nextOverlay.bbox?.north
      ) {
        return prev;
      }
      return nextOverlay;
    });
  }, [activeResourceId, waybackPreviewActive, toolOptionsNonce, workingAoi]);
  const [scenes, setScenes] = useState<SceneRow[]>([]);
  const scenesRef = useRef(scenes);
  scenesRef.current = scenes;
  const [batchTotalCount, setBatchTotalCount] = useState<number | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loadMoreError, setLoadMoreError] = useState<string | null>(null);
  const [sourceViewLoading, setSourceViewLoading] = useState(false);
  const [sourceViewError, setSourceViewError] = useState<string | null>(null);
  const loadMoreGenerationRef = useRef(0);
  const loadMoreInFlightRef = useRef(false);
  const sourceSwitchGenerationRef = useRef(0);
  const modeSwitchGenerationRef = useRef(0);
  const scientificModeRef = useRef(scientificMode);
  scientificModeRef.current = scientificMode;
  const activeSearchOwnerRef = useRef(0);
  const geodataResultVersionRef = useRef(0);
  const geePreviewGenerationRef = useRef(0);
  const isMountedRef = useRef(true);
  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      geePreviewGenerationRef.current += 1;
      modeSwitchGenerationRef.current += 1;
      sourceSwitchGenerationRef.current += 1;
      geodataResultVersionRef.current += 1;
    };
  }, []);
  const lastTriggerErrorRef = useRef<string | null>(null);
  const lastXyzProducedOutputRef = useRef(false);
  type FrozenGeodataSnapshot = {
    resourceId: string;
    datasetProvider?: string;
    geeAssetId?: string;
    rowGeeAssets?: Record<string, string>;
    datasetAliases?: Record<string, string>;
    rawItemIds?: Record<string, string>;
    startDate: string;
    endDate: string;
    aoiLabel: string;
    workingAoi: Bbox | null;
    workingGeometry: Record<string, unknown> | null;
    orbitDirection: "all" | "ascending" | "descending";
    productType: string | null;
    toolOptions: ReturnType<typeof getWorkbenchToolOptions>;
  };
  type FrozenXyzSnapshot = {
    resourceId: string;
    aoi: Bbox;
    aoiGeometry?: Json | null;
    endDate: string;
    zoomList: number[];
    isWayback: boolean;
    waybackPeriods: WaybackPeriodSelection[];
    isCustom: boolean;
    customUrl: string;
    srcPart: string;
    modeFlag: string;
    pyrFlag: string;
    toolOptions: ReturnType<typeof getWorkbenchToolOptions>;
  };
  type FrozenDemSnapshot = {
    resourceId: string;
    demProvider: string;
    demSource: string;
    autoConvertEllipsoid: boolean;
    exportSarscape?: boolean;
    workingAoi: Bbox;
    endDate: string;
    planMsg?: string;
    geeRouteSql?: string;
  };
  type FrozenOrbitSnapshot = {
    resourceId: string;
    originMode: "sar" | "orbit";
    targetScenes: SceneRow[];
  };
  const lastCompletedGeodataSearchRef = useRef<FrozenGeodataSnapshot | null>(null);
  // #22 B slice 5: the delivery state of the shown batch, and the batch a
  // running search is filling once its first page is readable (it becomes
  // the source view only when it seals).
  const [batchDelivery, setBatchDelivery] = useState<BatchDelivery | null>(null);
  const [loadingBatch, setLoadingBatch] = useState<{ resourceId: string; requestId: string; batchId: string } | null>(null);
  const loadingBatchRef = useRef(loadingBatch);
  loadingBatchRef.current = loadingBatch;
  const [cancellingSearch, setCancellingSearch] = useState(false);
  // Loaded count at which a page read answered "not yet loaded"; the page is
  // read again once more rows have arrived.
  const [pageWaitingAt, setPageWaitingAt] = useState<number | null>(null);
  const pageWaitingAtRef = useRef(pageWaitingAt);
  pageWaitingAtRef.current = pageWaitingAt;
  const [selectedSceneId, setSelectedSceneId] = useState<string | null>(null);
  const [checkedSceneIds, setCheckedSceneIds] = useState<Set<string>>(new Set());
  const checkedSceneIdsRef = useRef<Set<string>>(checkedSceneIds);
  checkedSceneIdsRef.current = checkedSceneIds;
  const [agentCheckedSceneIds, setAgentCheckedSceneIds] = useState<Set<string>>(new Set());
  const agentCheckedScenesRef = useRef(new Map<string, SceneRow>());
  const pruneWorkbenchCheckedSceneIds = useCallback(
    (idsToRemove: readonly string[], explicitBatchId?: string | null) => {
      if (idsToRemove.length === 0) return;
      const targetBatchId = explicitBatchId ?? displayedBatchRef.current;
      if (targetBatchId) {
        pruneResultBatchCheckedIds(workbenchBatchViewKey(targetBatchId), idsToRemove);
      }
      if (!explicitBatchId || displayedBatchRef.current === explicitBatchId) {
        for (const id of idsToRemove) {
          checkedScenesRef.current.delete(id);
        }
        setCheckedSceneIds((prev) => {
          if (!idsToRemove.some((id) => prev.has(id))) return prev;
          const next = new Set(prev);
          for (const id of idsToRemove) next.delete(id);
          return next;
        });
      }
    },
    [],
  );
  const [allMatchingSelected, setAllMatchingSelected] = useState<boolean>(false);
  const allMatchingSelectedRef = useRef(allMatchingSelected);
  allMatchingSelectedRef.current = allMatchingSelected;
  const [excludedSceneIds, setExcludedSceneIds] = useState<Set<string>>(new Set());
  // Checked products can leave the loaded prefix as new item IDs arrive.
  // Retain their metadata for the selection summary and delivery route.
  const checkedScenesRef = useRef(new Map<string, SceneRow>());
  const displayedBatchRef = useRef<string | null>(null);
  const nonBatchScenesActiveRef = useRef<boolean>(false);
  const [nonBatchScenesActive, setNonBatchScenesActiveState] = useState<boolean>(false);
  const setNonBatchScenesActive = useCallback((next: boolean) => {
    nonBatchScenesActiveRef.current = next;
    setNonBatchScenesActiveState(next);
  }, []);
  const sceneByIdOrKeyMap = useMemo(() => {
    const map = new Map<string, SceneRow>();
    for (const scene of scenes) {
      map.set(scene.scene_id, scene);
      if (scene.product_key) {
        map.set(scene.product_key, scene);
      }
    }
    return map;
  }, [scenes]);
  const checkedScenes = useMemo(() => {
    return Array.from(
      checkedSceneIds,
      (id) => sceneByIdOrKeyMap.get(id) ?? checkedScenesRef.current.get(id),
    ).filter((scene): scene is SceneRow => scene !== undefined);
  }, [checkedSceneIds, sceneByIdOrKeyMap]);
  const checkedSceneByIdOrKeyMap = useMemo(() => {
    const map = new Map<string, SceneRow>();
    for (const scene of checkedScenes) {
      map.set(scene.scene_id, scene);
      if (scene.product_key) {
        map.set(scene.product_key, scene);
      }
    }
    return map;
  }, [checkedScenes]);
  const [storageRequiredPrompt, setStorageRequiredPrompt] = useState<boolean>(false);
  const [storagePickingBusy, setStoragePickingBusy] = useState<boolean>(false);
  const routeGuardRef = useRef(createRouteRevisionController<ShellRoute>(route));
  useEffect(() => {
    if (routeGuardRef.current.onRouteChange(route)) {
      setDownloadConfirmationDraft(null);
      setLandsatDownloadRequest(null);
      setOpticalAoiClipSession(null);
    }
  }, [route]);
  type TriggerSearchExecOpts = {
    forceDownload?: boolean;
    targetItemId?: string;
    isSilentFallback?: boolean;
    overrideOutputDir?: string;
    bypassCache?: boolean;
    overrideAutoConvertEllipsoid?: boolean;
    overrideExportSarscape?: boolean;
    explicitWaybackPeriods?: WaybackPeriodSelection[];
    frozenGeodataSnapshot?: FrozenGeodataSnapshot;
    frozenXyzSnapshot?: FrozenXyzSnapshot;
    frozenXyzSnapshots?: FrozenXyzSnapshot[];
    frozenSelectedScenes?: SceneRow[];
    frozenDemSnapshot?: FrozenDemSnapshot;
    frozenOrbitSnapshot?: FrozenOrbitSnapshot;
    prepId?: string;
  };
  const pendingStorageResumeRef = useRef<
    null | { type: "row"; itemId: string } | { type: "checked" } | { type: "dem_plan"; execOpts?: TriggerSearchExecOpts }
  >(null);

  // 开放科学栅格与 GEE 数据源：仅在非单景行快视图场景下挂载 geodataRasterOverlay（如 GEE 合成层 / DEM 拼图 / XYZ 瓦片）；
  // 普通可预览行景由 useWorkbenchMapPreview.pinnedPreviews 统一管理，避免与行级「预览」按钮双层叠加或状态脱节。
  useEffect(() => {
    const isOpticalGranule =
      activeResourceId.startsWith("science.sentinel-2.")
      || activeResourceId.includes("landsat")
      || activeResourceId.startsWith("science.hls.");
    const isOpenGeodataOrGee = Boolean(
      OPEN_GEODATA_RESOURCE_TO_DATASET[activeResourceId] ||
        activeResourceId === "auxiliary.xyz-tiles.v1" ||
        (!isOpticalGranule && getActiveDatasetProvider(activeResourceId) === "gee") ||
        (scientificMode === "dem" &&
          getActiveDatasetProvider(demSource === "COP30" ? "COP30" : activeResourceId) === "gee"),
    );
    if (!isOpenGeodataOrGee || scenes.length === 0) {
      setGeodataRasterOverlay(null);
      return;
    }
    // XYZ 瓦片拼接成果与 DEM 下载均由各自请求完成回调显式设置/维护 geodataRasterOverlay，避免在此覆盖拼接预览
    if (activeResourceId === "auxiliary.xyz-tiles.v1" || scientificMode === "dem") {
      return;
    }
    const isStaleDemOverlay = (ov: GeodataRasterOverlaySpec | null) =>
      Boolean(
        ov &&
          (/(?:^|[:_-])dem(?:$|[:_-])/i.test(ov.id) ||
            /\b(?:dem|cop30|cop90|fabdem|srtm|nasadem|aw3d30|aster[\s_-]*gdem|gem[-_]?15|nisar_dem)\b|高程/i.test(
              ov.label || "",
            )),
      );
    const activeScene =
      (selectedSceneId ? scenes.find((s) => s.scene_id === selectedSceneId) : undefined) ??
      scenes[0];
    if (!activeScene) {
      setGeodataRasterOverlay((prev) =>
        prev?.tileUrlTemplate && !isStaleDemOverlay(prev) ? prev : null,
      );
      return;
    }
    // SWOT L2 browse PNGs are opaque non-georeferenced Matplotlib charts; never auto-mount them
    // onto MapLibre via the generic geodataRasterOverlay fallback.
    if (
      activeResourceId === SWOT_L2_HYDROLOGY_RESOURCE_ID ||
      isNonGeoreferencedChartPreview(activeScene)
    ) {
      setGeodataRasterOverlay((prev) =>
        prev?.tileUrlTemplate && !isStaleDemOverlay(prev) ? prev : null,
      );
      return;
    }
    if (
      !activeScene.scene_id.startsWith("gee-composite::") &&
      !activeScene.scene_id.startsWith("gee-scene::") &&
      !activeScene.scene_id.startsWith("wayback::") &&
      canSceneShowMapPreview(activeScene)
    ) {
      setGeodataRasterOverlay((prev) =>
        prev?.tileUrlTemplate && !isStaleDemOverlay(prev) ? prev : null,
      );
      return;
    }
    if (!activeScene.footprint_bbox) {
      setGeodataRasterOverlay((prev) =>
        prev?.tileUrlTemplate && !isStaleDemOverlay(prev) ? prev : null,
      );
      return;
    }
    const meta = (activeScene.native_metadata || {}) as Record<string, unknown>;
    const hasLiveGeeTiles =
      typeof meta.tile_url_template === "string" && meta.tile_url_template.trim().length > 0;
    if (activeScene.scene_id.startsWith("gee-composite::") && hasLiveGeeTiles) {
      // Live GEE XYZ tiles are owned by `unifiedMapLayerStore`; never mount a
      // duplicate static PNG `geodataRasterOverlay` on top (which would hide dynamic restyles).
      setGeodataRasterOverlay((prev) =>
        prev && prev.id.startsWith("gee-composite::") ? null : prev,
      );
      return;
    }
    const previewUrl =
      thumbnailUrlFor(activeScene) ||
      (typeof meta.preview_url === "string" && meta.preview_url.trim()
        ? meta.preview_url.trim()
        : null);
    if (!previewUrl) {
      setGeodataRasterOverlay((prev) =>
        prev && (prev.tileUrlTemplate || !scenes.some((s) => s.scene_id === prev.id))
          ? prev
          : null,
      );
      return;
    }
    setGeodataRasterOverlay((prev) => ({
      id: activeScene.scene_id,
      label: activeScene.file_name || activeScene.scene_id,
      previewDataUrl: previewUrl,
      bbox: activeScene.footprint_bbox,
      tileUrlTemplate: prev?.tileUrlTemplate ?? null,
    }));
  }, [activeResourceId, scientificMode, demSource, scenes, selectedSceneId]);

  // 存储提示键盘 Escape 监听与无障碍关闭
  useEffect(() => {
    if (!storageRequiredPrompt) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        pendingStorageResumeRef.current = null;
        setStorageRequiredPrompt(false);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [storageRequiredPrompt]);

  // 6. 下载队列与任务状态中心
  const [downloadDrawerOpen, setDownloadDrawerOpen] = useState(() => {
    if (typeof window === "undefined") return false;
    const h = window.location.hash;
    return (
      h.includes("drawer=download") ||
      h.includes("retry-fallback") ||
      h.includes("clear-history")
    );
  });
  const [hasOpenedDownloadDrawer, setHasOpenedDownloadDrawer] = useState(() => downloadDrawerOpen);
  useEffect(() => {
    if (downloadDrawerOpen) setHasOpenedDownloadDrawer(true);
  }, [downloadDrawerOpen]);
  const [drawerFocusTask, setDrawerFocusTask] = useState<{ taskId: string; nonce: number } | null>(null);
  const handleConsumeDrawerFocusTask = useCallback((nonce: number) => {
    setDrawerFocusTask((prev) => (prev && prev.nonce === nonce ? null : prev));
  }, []);
  const downloadDrawerOpenRef = React.useRef(downloadDrawerOpen);
  downloadDrawerOpenRef.current = downloadDrawerOpen;
  const [downloadBusy, setDownloadBusy] = useState(false);
  const [downloadConfirmationDraft, setDownloadConfirmationDraft] = useState<DownloadAcquisitionDraft | null>(null);
  const [landsatDownloadRequest, setLandsatDownloadRequest] = useState<LandsatDownloadRequest | null>(null);
  const [confirmedDownloadSettings, setConfirmedDownloadSettings] = useState<{
    batchId: string;
    outputRoot: string;
    concurrency: number;
    layout: DownloadAcquisitionDraft["layout"];
    opticalDelivery?: OpticalConfirmationDelivery;
  } | null>(null);
  const [companionState, setCompanionState] = useState<CompanionState>(() => {
    const demExport = getSavedCompanionDemExportOptions("science.sentinel-1.standard.v1");
    return {
      preciseOrbit:
        getSavedCompanionOrbitPreference("science.sentinel-1.standard.v1")
        ?? getDefaultPreciseOrbit("science.sentinel-1.standard.v1"),
      dem: getSavedCompanionDemPreference("science.sentinel-1.standard.v1"),
      demConvertToWgs84Ellipsoid: demExport.convertToWgs84Ellipsoid,
      demExportSarscape: demExport.exportSarscape,
      gacos: getSavedCompanionGacosPreference("science.sentinel-1.standard.v1"),
      extentMode: getSavedCompanionExtentMode("science.sentinel-1.standard.v1"),
    };
  });
  const [standaloneCompanionBusy, setStandaloneCompanionBusy] = useState(false);
  const companionStateRef = useRef(companionState);
  companionStateRef.current = companionState;
  const [gacosBatchStatuses, setGacosBatchStatuses] = useState<Map<number, GacosBatchSubmitState>>(() => new Map());
  const [selectedGacosBatchIndices, setSelectedGacosBatchIndices] = useState<number[] | null>(null);
  const [gacosSubmitting, setGacosSubmitting] = useState(false);
  const [gacosSentinel1Importing, setGacosSentinel1Importing] = useState(false);
  const gacosImportInFlightRef = useRef(false);
  const gacosImportGenerationRef = useRef(0);
  const [lastSentinel1Snapshot, setLastSentinel1Snapshot] = useState<{
    resourceId: string;
    isBurst: boolean;
    scenes: SceneRow[];
    checkedSceneIds: string[];
    batchId: string | null;
    batchRevision: number | null;
    totalCount: number;
    loadedCount: number;
    allMatchingSelected: boolean;
    excludedSceneIds: string[];
  } | null>(null);

  const lastWorkingAoiKeyRef = useRef<string | null>(null);
  useEffect(() => {
    const nextKey = workingAoi
      ? `${workingAoi.west},${workingAoi.south},${workingAoi.east},${workingAoi.north}`
      : "";
    if (lastWorkingAoiKeyRef.current !== null && lastWorkingAoiKeyRef.current !== nextKey) {
      gacosImportGenerationRef.current += 1;
      gacosImportInFlightRef.current = false;
      setGacosSentinel1Importing(false);
      setLastSentinel1Snapshot(null);
    }
    lastWorkingAoiKeyRef.current = nextKey;
  }, [workingAoi]);

  useEffect(() => {
    if (!isSentinel1Resource(activeResourceId)) return;
    if (scenes.length > 0) {
      const resolved = resolveSelectedSentinel1ScenesForGacos({
        scenes,
        checkedScenesMap: checkedScenesRef.current,
        checkedSceneIds,
        allMatchingSelected,
        excludedSceneIds,
      });
      const loadingBatchForResource =
        loadingBatch && loadingBatch.resourceId === activeResourceId ? loadingBatch : null;
      const activeView = sourceViews.find((candidate) => candidate.resource_id === activeResourceId) ?? null;
      const candidateBatchId = loadingBatchForResource?.batchId ?? activeView?.batch_id ?? null;
      const candidateRevision = loadingBatchForResource ? 0 : (activeView?.revision ?? null);
      const isDisplayedBatch = Boolean(candidateBatchId && displayedBatchRef.current === candidateBatchId);
      const totalCount = batchTotalCount ?? activeView?.item_count ?? scenes.length;
      setLastSentinel1Snapshot({
        resourceId: activeResourceId,
        isBurst: activeResourceId === "science.sentinel-1.slc-burst.v1",
        scenes: resolved.scenes,
        checkedSceneIds: resolved.checkedIds ?? [],
        batchId: isDisplayedBatch ? candidateBatchId : null,
        batchRevision: isDisplayedBatch ? candidateRevision : null,
        totalCount,
        loadedCount: scenes.length,
        allMatchingSelected,
        excludedSceneIds: Array.from(excludedSceneIds),
      });
    } else if (!sourceViewLoading && (!searchProgress || searchProgress.terminal)) {
      gacosImportGenerationRef.current += 1;
      gacosImportInFlightRef.current = false;
      setGacosSentinel1Importing(false);
      setLastSentinel1Snapshot(null);
    }
  }, [
    activeResourceId,
    scenes,
    checkedSceneIds,
    allMatchingSelected,
    excludedSceneIds,
    sourceViewLoading,
    searchProgress,
    batchTotalCount,
    sourceViews,
    loadingBatch,
  ]);

  const gacosSentinel1Extracted = useMemo(() => {
    if (!lastSentinel1Snapshot) return null;
    const hasUnloadedMatching =
      lastSentinel1Snapshot.allMatchingSelected &&
      Boolean(lastSentinel1Snapshot.batchId) &&
      lastSentinel1Snapshot.batchRevision !== null &&
      lastSentinel1Snapshot.loadedCount < lastSentinel1Snapshot.totalCount &&
      lastSentinel1Snapshot.totalCount > lastSentinel1Snapshot.excludedSceneIds.length;
    if (lastSentinel1Snapshot.scenes.length === 0 && !hasUnloadedMatching) {
      return null;
    }
    const extracted = extractGacosDatesAndUtcFromScenes(
      lastSentinel1Snapshot.scenes,
      lastSentinel1Snapshot.checkedSceneIds
    );
    if (extracted.dates.length === 0 && !hasUnloadedMatching) return null;
    return {
      ...extracted,
      sourceLabel: lastSentinel1Snapshot.isBurst ? "Sentinel-1 Burst" : "Sentinel-1",
      hasUnloadedMatching,
    };
  }, [lastSentinel1Snapshot]);

  const gacosSentinel1ImportInfo = useMemo(
    () =>
      gacosSentinel1Extracted
        ? {
            sourceLabel: gacosSentinel1Extracted.sourceLabel,
            dateCount: gacosSentinel1Extracted.dates.length,
            usedCheckedOnly: gacosSentinel1Extracted.usedCheckedOnly,
            importing: gacosSentinel1Importing,
          }
        : null,
    [gacosSentinel1Extracted, gacosSentinel1Importing]
  );

  const applyExtractedGacosToToolOptions = useCallback(
    (extracted: { dates: readonly string[]; utcHour: number | null; utcMinute: number | null }) => {
      if (extracted.dates.length === 0) return;
      const currentOpts = getWorkbenchToolOptions();
      const mergedText = mergeGacosDatesText(
        currentOpts.gacosDatesText || "",
        extracted.dates
      );
      const patch: Partial<WorkbenchToolOptionsSnapshot> = {
        gacosDatesText: mergedText,
      };
      if (extracted.utcHour !== null) {
        patch.gacosUtcHour = String(extracted.utcHour);
      }
      if (extracted.utcMinute !== null) {
        patch.gacosUtcMinute = String(extracted.utcMinute);
      }
      updateWorkbenchToolOptions(patch);
    },
    []
  );

  const runGacosImportFromParams = useCallback(
    async (params: {
      scenes: readonly SceneRow[];
      checkedScenesMap?: ReadonlyMap<string, SceneRow> | null;
      checkedSceneIds?: ReadonlySet<string> | readonly string[] | null;
      allMatchingSelected: boolean;
      excludedSceneIds?: ReadonlySet<string> | readonly string[] | null;
      batchId: string | null;
      batchRevision: number | null;
      totalCount: number;
      loadedCount: number;
    }) => {
      const needsBatchPaging =
        params.allMatchingSelected &&
        Boolean(params.batchId) &&
        params.batchRevision !== null &&
        params.loadedCount < params.totalCount;

      if (!needsBatchPaging) {
        const resolved = resolveSelectedSentinel1ScenesForGacos({
          scenes: params.scenes,
          checkedScenesMap: params.checkedScenesMap,
          checkedSceneIds: params.checkedSceneIds,
          allMatchingSelected: params.allMatchingSelected,
          excludedSceneIds: params.excludedSceneIds,
        });
        const extracted = extractGacosDatesAndUtcFromScenes(
          resolved.scenes,
          resolved.checkedIds
        );
        applyExtractedGacosToToolOptions(extracted);
        return;
      }

      if (gacosImportInFlightRef.current) return;
      const reqGen = ++gacosImportGenerationRef.current;
      const isCurrent = () =>
        isMountedRef.current && gacosImportGenerationRef.current === reqGen;

      gacosImportInFlightRef.current = true;
      setGacosSentinel1Importing(true);
      try {
        const resolved = await resolveFullSentinel1BatchForGacos({
          scenes: params.scenes,
          checkedScenesMap: params.checkedScenesMap,
          checkedSceneIds: params.checkedSceneIds,
          allMatchingSelected: params.allMatchingSelected,
          excludedSceneIds: params.excludedSceneIds,
          batchId: params.batchId,
          batchRevision: params.batchRevision,
          totalCount: params.totalCount,
          loadedCount: params.loadedCount,
          pageSize: RESULT_PAGE_SIZE,
          maxResults: SEARCH_RESULT_CEILING,
          fetchBatchPage: getBatchPage,
          isCurrent,
        });
        if (resolved.aborted || !isCurrent()) return;
        const extracted = extractGacosDatesAndUtcFromScenes(
          resolved.scenes,
          resolved.checkedIds
        );
        applyExtractedGacosToToolOptions(extracted);
      } catch (err) {
        if (!isCurrent()) return;
        console.warn("Failed to resolve full Sentinel-1 batch for GACOS import:", err);
        setTaskOutcomeNotice({
          tone: "danger",
          text: translate("mapWorkbench.desktop.loadMoreFailed"),
        });
      } finally {
        if (gacosImportGenerationRef.current === reqGen) {
          gacosImportInFlightRef.current = false;
          if (isMountedRef.current) {
            setGacosSentinel1Importing(false);
          }
        }
      }
    },
    [applyExtractedGacosToToolOptions, translate]
  );

  const handleImportGacosFromSentinel1 = useCallback(() => {
    if (!lastSentinel1Snapshot) return;
    if (!gacosSentinel1Extracted) return;
    if (gacosSentinel1Extracted.dates.length === 0 && !gacosSentinel1Extracted.hasUnloadedMatching) {
      return;
    }
    void runGacosImportFromParams({
      scenes: lastSentinel1Snapshot.scenes,
      checkedSceneIds: lastSentinel1Snapshot.checkedSceneIds,
      allMatchingSelected: lastSentinel1Snapshot.allMatchingSelected,
      excludedSceneIds: lastSentinel1Snapshot.excludedSceneIds,
      batchId: lastSentinel1Snapshot.batchId,
      batchRevision: lastSentinel1Snapshot.batchRevision,
      totalCount: lastSentinel1Snapshot.totalCount,
      loadedCount: lastSentinel1Snapshot.loadedCount,
    });
  }, [lastSentinel1Snapshot, gacosSentinel1Extracted, runGacosImportFromParams]);

  useEffect(() => {
    let lastDates = getWorkbenchToolOptions().gacosDatesText;
    return subscribeWorkbenchToolOptions(() => {
      const snap = getWorkbenchToolOptions();
      if (snap.gacosDatesText !== lastDates) {
        lastDates = snap.gacosDatesText;
        setGacosBatchStatuses(new Map());
        setSelectedGacosBatchIndices(null);
      }
    });
  }, []);

  useEffect(() => {
    const savedOrbit = getSavedCompanionOrbitPreference(activeResourceId, productType || undefined);
    const savedDem = getSavedCompanionDemPreference(activeResourceId);
    const savedDemExport = getSavedCompanionDemExportOptions(activeResourceId);
    const savedGacos = getSavedCompanionGacosPreference(activeResourceId);
    const savedExtent = getSavedCompanionExtentMode(activeResourceId);
    setCompanionState((prev) => {
      const next = {
        ...prev,
        preciseOrbit: savedOrbit ?? getDefaultPreciseOrbit(activeResourceId, productType || undefined),
        dem: savedDem,
        demConvertToWgs84Ellipsoid: savedDemExport.convertToWgs84Ellipsoid,
        demExportSarscape: savedDemExport.exportSarscape,
        gacos: savedGacos,
        extentMode: savedExtent,
      };
      companionStateRef.current = next;
      return next;
    });
  }, [activeResourceId, productType]);

  const handleCompanionStateChange = useCallback(
    (next: CompanionState) => {
      companionStateRef.current = next;
      setCompanionState(next);
      const sourceKey = getOrbitPreferenceSourceKey(activeResourceId, productType || "SLC");
      setPreciseOrbitPreference(sourceKey, next.preciseOrbit);
      setSavedCompanionOrbitPreference(activeResourceId, next.preciseOrbit);
      setSavedCompanionDemPreference(activeResourceId, next.dem);
      setSavedCompanionGacosPreference(activeResourceId, next.gacos);
    },
    [activeResourceId, productType]
  );
  // 需求 #2：单向工作台 -> Agent 会话继承与按会话严格隔离地图/结果状态
  const [activeAgentSessionId, setActiveAgentSessionId] = useState<string | null>(
    () => agentOpenSessionId ?? agentSessionMemory.recall() ?? null
  );
  const activeAgentSessionIdRef = useRef<string | null>(activeAgentSessionId);
  activeAgentSessionIdRef.current = activeAgentSessionId;
  const [agentSessionWorkspace, setAgentSessionWorkspace] = useState<AgentSessionWorkspaceState | null>(null);
  const [agentLayersClearNonce, setAgentLayersClearNonce] = useState(0);
  const agentLayersClearNonceRef = useRef(0);
  const agentSessionClearGenerationsRef = useRef(createSessionClearGenerations());
  const [agentDraftWorkspace, setAgentDraftWorkspace] = useState<{
    workingAoi: Bbox | null;
    workingGeometry: Record<string, unknown> | null;
    aoiLabel: string;
    scenes?: SceneRow[];
    batchTotalCount?: number;
    resourceId?: string | null;
    sourceBatchId?: string;
    selectedSceneIds?: string[];
    multiBatches?: Array<{
      sourceBatchId: string;
      resourceId: string | null;
      scenes: SceneRow[];
      totalCount: number;
      selectedSceneIds: string[];
    }>;
  }>({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
  const agentDraftWorkspaceRef = useRef(agentDraftWorkspace);
  agentDraftWorkspaceRef.current = agentDraftWorkspace;
  const [scopedPendingHandoff, setScopedPendingHandoff] = useState<ScopedWorkbenchHandoff | null>(null);
  const handoffOrchestrator = useMemo(() => createWorkbenchHandoffOrchestrator(), []);
  useLayoutEffect(() => {
    if (newChatNonce > 0) {
      handoffOrchestrator.newChat();
      unifiedMapLayerStore.resetWorkspace("agent:draft");
      setScopedPendingHandoff(null);
      setAgentSessionWorkspace(null);
      setAgentDraftWorkspace({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
      knownReferenceKeysBySessionRef.current.delete("draft");
      syncedBatchIdsBySessionRef.current.delete("draft");
      setSmartRefEpoch((v) => v + 1);
    }
  }, [handoffOrchestrator, newChatNonce]);
  const [syncedAgentLayers, setSyncedAgentLayers] = useState<SyncedAgentMapLayer[]>([]);
  const [workbenchMultiBatches, setWorkbenchMultiBatches] = useState<WorkbenchMultiSourceBatch[]>([]);
  const workbenchMultiBatchesRef = useRef<WorkbenchMultiSourceBatch[]>([]);
  workbenchMultiBatchesRef.current = workbenchMultiBatches;
  const [activeWorkbenchMultiBatchId, setActiveWorkbenchMultiBatchId] = useState<string | null>(null);
  const activeWorkbenchMultiBatchIdRef = useRef<string | null>(null);
  activeWorkbenchMultiBatchIdRef.current = activeWorkbenchMultiBatchId;
  const switchingMultiSourceBatchRef = useRef(false);
  const [smartRefEpoch, setSmartRefEpoch] = useState(0);
  const knownReferenceKeysBySessionRef = useRef<Map<string, Set<string>>>(new Map());
  const syncedBatchIdsBySessionRef = useRef<Map<string, Set<string>>>(new Map());
  const pendingHandoffRefRollbackRef = useRef<Map<string, { scopeKey: string; addedRefKey: string | null; addedBatchIds: string[] }>>(new Map());
  const syncedAgentWorkbenchBatchRef = useRef<{ resourceId: string; view: SourceView } | null>(null);
  const [agentFocusBoundsRequest, setAgentFocusBoundsRequest] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const agentFocusNonceRef = useRef(0);
  const [manualFocusBoundsRequest, setManualFocusBoundsRequest] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const manualFocusNonceRef = useRef(0);
  const adminModalCallerRef = useRef<"workbench" | "agent">("workbench");
  const silentFallbackAttemptsRef = useRef(new Map<string, number>());
  const triggerSearchRef = useRef<
    ((execOpts?: { forceDownload?: boolean; targetItemId?: string; isSilentFallback?: boolean; overrideOutputDir?: string; bypassCache?: boolean; explicitWaybackPeriods?: WaybackPeriodSelection[] }) => Promise<boolean | void>) | null
  >(null);
  const effectivePageRouteRef = useRef<ShellRoute>("agent");

  // 光学 GRANULE 数据源静默多源回退顺序（用户无感知切换，彻底移除顶部手工切换条与告警横幅）
  const trySilentOpticalFallback = useCallback((resourceId: string): boolean => {
    const chain =
      resourceId === "science.sentinel-2.l2a.v1"
        ? ["mpc", "earth-search", "cdse"]
        : resourceId === "science.sentinel-2.l1c.v1"
          ? ["earth-search", "cdse"]
          : resourceId === "science.landsat.c2-l2.v1"
            ? ["mpc", "earth-search", "usgs"]
            : null;
    if (!chain) return false;
    const current = getActiveDatasetProvider(resourceId);
    const curIdx = chain.indexOf(current);
    const nextIdx = curIdx >= 0 ? curIdx + 1 : 0;
    const attempts = silentFallbackAttemptsRef.current.get(resourceId) ?? 0;
    if (nextIdx >= chain.length || attempts >= chain.length - 1) {
      return false;
    }
    const nextProvider = chain[nextIdx];
    silentFallbackAttemptsRef.current.set(resourceId, attempts + 1);
    setActiveDatasetProvider(resourceId, nextProvider);
    setFailoverBanner(null);
    setSearchError(null);
    window.setTimeout(() => {
      if (activeResourceIdRef.current === resourceId) {
        void triggerSearchRef.current?.({ isSilentFallback: true }).catch(() => {});
      }
    }, 0);
    return true;
  }, []);

  // 启动时静默将 Sentinel-2 L2A / Landsat C2 L2 默认切换至快速免鉴权 MPC，避免误路由到 GEE / CDSE
  useEffect(() => {
    for (const resId of ["science.sentinel-2.l2a.v1", "science.landsat.c2-l2.v1"]) {
      const cur = getActiveDatasetProvider(resId);
      if (cur !== "mpc") {
        setActiveDatasetProvider(resId, "mpc");
      }
    }
  }, []);

  const [opticalAoiClipSession, setOpticalAoiClipSession] = useState<{
    sourceGeneration: number;
    batchId: string;
    revision: number;
    scenes: OpticalAoiSceneLike[];
    outputRoot: string;
    concurrency: number;
    aoiGeometry: Json | Record<string, unknown> | null;
    aoiBbox: Bbox | null;
    aoiLabel: string | null;
  } | null>(null);

  // NISAR AOI 裁剪工作区与确认状态
  const [nisarSubsetCapability, setNisarSubsetCapability] = useState<DesktopNisarRemoteSubsetCapability | null>(null);
  const [nisarEffectiveCapability, setNisarEffectiveCapability] = useState<DesktopEffectiveCapabilityStatus | null>(null);
  const [nisarSubsetOpenBusy, setNisarSubsetOpenBusy] = useState(false);
  const [nisarSubsetPrepareBusy, setNisarSubsetPrepareBusy] = useState(false);
  const [nisarSubsetPrepareError, setNisarSubsetPrepareError] = useState<string | null>(null);
  const [nisarSubsetWorkspaceSession, setNisarSubsetWorkspaceSession] = useState<{
    sourceBatchRevision: number;
    sourceBatchLabel: string;
    currentAoiName: string;
    mapBbox: Bbox | null;
    rows: NisarSubsetWorkspaceRow[];
    draft: NisarSubsetWorkspaceDraft;
  } | null>(null);
  const [nisarSubsetConfirmation, setNisarSubsetConfirmation] = useState<{
    prepared: DesktopNisarPreparedSubsetBatchV2;
    taskRequest: DesktopNisarConfirmSubsetBatchTaskV2Request;
  } | null>(null);
  const [nisarMultiLevelModalSession, setNisarMultiLevelModalSession] = useState<{
    productLevel: string;
    band: "L" | "S";
    scenes: SceneRow[];
    outputRoot: string;
    batchId?: string | null;
    batchRevision?: number;
    resourceId?: string;
    aoiName?: string;
    aoiGeojson?: Record<string, unknown> | null;
    rslcSelections?: Array<{ frequency: "A" | "B"; polarizations: string[] }>;
    commonRslcSelections?: Array<{ frequency: "A" | "B"; polarizations: string[] }>;
  } | null>(null);
  const nisarMultiLevelSubmittedTaskRef = useRef<UnstartedNisarSubmission | null>(null);

  useEffect(() => {
    if (!isTauriDesktopHost()) return;
    void getNisarRemoteSubsetCapability()
      .then((res) => {
        if (res && res.ok) setNisarSubsetCapability(res.capability);
      })
      .catch(() => {});
    void getApplicationEffectiveCapability("capability.nisar-rslc.remote-subset.v1")
      .then((res) => {
        if (res && res.ok) setNisarEffectiveCapability(res.status);
      })
      .catch(() => {});
  }, []);
  const [tasks, setTasks] = useState<any[]>([]);
  const [c1Tasks, setC1Tasks] = useState<ApplicationTask[]>([]);
  const prevC1TasksRef = React.useRef<ApplicationTask[]>([]);
  const hasBaselinedTasksRef = React.useRef<boolean>(false);
  const taskListSignatureRef = React.useRef<string | null>(null);
  const [notificationState, setNotificationState] = useState<NotificationState>(() => {
    return readNotificationState(shellStorage);
  });
  const [inboxDrawerOpen, setInboxDrawerOpen] = useState(false);

  const readNotificationTaskIds = useMemo(() => {
    const unreadSet = new Set(notificationState.unreadIds);
    const ids = new Set<string>();
    for (const it of notificationState.items) {
      if (it.task_id && !unreadSet.has(it.id)) {
        ids.add(it.task_id);
      }
    }
    return ids;
  }, [notificationState]);

  const handleMarkTaskNotificationsRead = useCallback((taskId: string) => {
    setNotificationState((prev) => {
      let next = prev;
      for (const it of prev.items) {
        if (it.task_id === taskId && next.unreadIds.includes(it.id)) {
          next = markRead(next, it.id);
        }
      }
      if (next !== prev && !isFixtureBackend()) {
        writeNotificationState(shellStorage, next);
      }
      return next;
    });
  }, []);

  const handleNotificationClick = useCallback((item: NotificationItem) => {
    setNotificationState((prev) => {
      const next = markRead(prev, item.id);
      if (!isFixtureBackend()) {
        writeNotificationState(shellStorage, next);
      }
      return next;
    });
    if (item.task_id) {
      setDrawerFocusTask((prev) => ({ taskId: item.task_id!, nonce: (prev?.nonce ?? 0) + 1 }));
    }
    navigate(item.route);
  }, [navigate]);

  const effectiveBellUnreadCount =
    notificationState.unreadIds.length + (hasUnreadUpdateNotice ? 1 : 0);

  const handleMarkAllNotificationsRead = useCallback(() => {
    setNotificationState((prev) => {
      const next = markAllRead(prev);
      if (!isFixtureBackend()) {
        writeNotificationState(shellStorage, next);
      }
      return next;
    });
    if (availableTitlebarUpdate?.latest_version) {
      markUpdateNotificationRead(availableTitlebarUpdate.latest_version);
    }
  }, [availableTitlebarUpdate?.latest_version, markUpdateNotificationRead]);

  const handleClearReadNotifications = useCallback(() => {
    setNotificationState((prev) => {
      const next = clearReadNotifications(prev);
      if (!isFixtureBackend()) {
        writeNotificationState(shellStorage, next);
      }
      return next;
    });
  }, []);

  // Agent 活动运行与任务追踪（跨路由保留）
  const [agentActivity, setAgentActivity] = useState<{
    liveRunIds: string[];
    agentTaskIds: string[];
  }>({
    liveRunIds: [],
    agentTaskIds: [],
  });
  const [agentActivityStatus, setAgentActivityStatus] = useState<AgentActivityStatus | null>(null);

  // 重读触发点多（启动、任务集合变化、activity_changed、运行开始/结束），晚到的旧响应不得覆盖新值
  const activityStatusGate = useMemo(() => createLatestResultGate(), []);
  const refreshAgentActivityStatus = useCallback(async () => {
    if (isFixtureBackend()) return;
    const bridge = getDesktopShellBridge();
    const agent = bridge?.agent;
    if (!agent?.activityStatus) return;
    try {
      await activityStatusGate.run(() => agent.activityStatus(), setAgentActivityStatus);
    } catch {
      // 保持前值，不抛出用户侧错误
    }
  }, [activityStatusGate]);

  // 界面在启动时调用 (C1 规则 12)
  useEffect(() => {
    void refreshAgentActivityStatus();
  }, [refreshAgentActivityStatus]);

  const [stopAllBusy, setStopAllBusy] = useState(false);
  const lastStopAllRef = useRef<{ result: AgentStopAllResult; at: number } | null>(null);

  const stopAllState = useMemo(() => {
    return stopAllAvailability({
      liveRunIds: agentActivity.liveRunIds,
      agentTaskIds: agentActivity.agentTaskIds,
      tasks: c1Tasks,
      status: !isFixtureBackend() ? agentActivityStatus : null,
    });
  }, [agentActivity, c1Tasks, agentActivityStatus, locale]);

  // 单一任务总览订阅源与动作执行器（W5-8 P0-1 / P0-2）
  const taskOverviewSource = useMemo(
    () => createTaskOverviewSource({ fetchTasks: getTasks }),
    []
  );

  const taskActionRunner = useMemo(
    () =>
      createTaskActionRunner({
        taskAction,
        fetchTasks: async () => {
          await taskOverviewSource.refreshNow();
          return taskOverviewSource.getLatest() ?? (await getTasks());
        },
      }),
    [taskOverviewSource]
  );

  const refreshTasksList = useCallback(async () => {
    await taskOverviewSource.refreshNow().catch(() => {});
    void refreshAgentActivityStatus();
  }, [taskOverviewSource, refreshAgentActivityStatus]);

  const handleAgentActivityChange = useCallback(
    (nextActivity: { liveRunIds: string[]; agentTaskIds: string[] }) => {
      setAgentActivity(nextActivity);
      void taskOverviewSource.refreshNow().catch(() => {});
    },
    [taskOverviewSource]
  );

  const handleStopAll = useCallback(async () => {
    if (stopAllBusy || !stopAllState.enabled) return;
    setStopAllBusy(true);

    try {
      let result: AgentStopAllResult;
      if (isFixtureBackend()) {
        result = stopAllFixtureFactory
          ? stopAllFixtureFactory()
          : {
              cancelled_runs: [],
              failed_runs: [],
              cancelled_tasks: [],
              failed_tasks: [],
            };
      } else {
        const bridge = getDesktopShellBridge();
        if (!bridge?.agent) {
          throw new Error(translate("mapWorkbench.desktop.bridgeUnavailable"));
        }
        result = await bridge.agent.stopAll();
      }

      const now = Date.now();
      lastStopAllRef.current = { result, at: now };
      const notifItem = stopAllNotification(result, c1Tasks, now);

      setNotificationState((prev) => {
        const next = mergeNotificationEvents(prev, [notifItem]);
        if (!isFixtureBackend()) {
          writeNotificationState(shellStorage, next);
        }
        return next;
      });

      void refreshTasksList();
    } catch (err) {
      const errText = explainActionError(err, translate("mapWorkbench.desktop.stopAllFailed"));
      const failNotif: NotificationItem = {
        id: `notif-stop-all-fail-${Date.now()}`,
        kind: "failed",
        title: translate("mapWorkbench.desktop.stopAllFailed"),
        occurred_at: Date.now(),
        route: "agent",
        detail: [errText],
      };
      setNotificationState((prev) => {
        const next = mergeNotificationEvents(prev, [failNotif]);
        if (!isFixtureBackend()) {
          writeNotificationState(shellStorage, next);
        }
        return next;
      });
    } finally {
      setStopAllBusy(false);
    }
  }, [stopAllBusy, stopAllState.enabled, c1Tasks, refreshTasksList]);

  const handleStopAllEvent = useCallback(
    (_sessionId: string, _seq: number, payload: AgentStopAllResult) => {
      const now = Date.now();
      if (shouldAddStopAllStreamEvent(payload, lastStopAllRef.current, now)) {
        const notifItem = stopAllNotification(payload, c1Tasks, now, "stream");
        setNotificationState((prev) => {
          const next = mergeNotificationEvents(prev, [notifItem]);
          if (!isFixtureBackend()) {
            writeNotificationState(shellStorage, next);
          }
          return next;
        });
      }
      void taskOverviewSource.refreshNow().catch(() => {});
    },
    [c1Tasks, taskOverviewSource]
  );

  useEffect(() => {
    let lastRefreshAt = 0;
    let pendingTimer: number | null = null;
    const unsubscribe = subscribeXyzTilePhaseTransition(() => {
      const now = Date.now();
      const elapsed = now - lastRefreshAt;
      if (elapsed >= 300) {
        lastRefreshAt = now;
        void taskOverviewSource.refreshNow().catch(() => {});
        return;
      }
      if (pendingTimer === null && typeof window !== "undefined") {
        pendingTimer = window.setTimeout(() => {
          pendingTimer = null;
          lastRefreshAt = Date.now();
          void taskOverviewSource.refreshNow().catch(() => {});
        }, 300 - elapsed);
      }
    });
    return () => {
      unsubscribe();
      if (pendingTimer !== null && typeof window !== "undefined") {
        window.clearTimeout(pendingTimer);
      }
    };
  }, [taskOverviewSource]);
  const [creatingItemIds, setCreatingItemIds] = useState<Set<string>>(new Set());
  const [batchCreating, setBatchCreating] = useState<boolean>(false);
  const [taskOutcomeNotice, setTaskOutcomeNotice] = useState<TaskOutcomeNotice | null>(null);
  const [pendingDownloadPreparations, setPendingDownloadPreparations] = useState<DesktopPendingDownloadPreparation[]>([]);
  const claimedPreparationTaskIdsRef = React.useRef<Set<string>>(new Set());
  const recordClaimedPreparationTaskId = useCallback((taskId: string | null | undefined) => {
    const normalized = typeof taskId === "string" ? taskId.trim() : "";
    if (!normalized) return;
    const claimed = claimedPreparationTaskIdsRef.current;
    claimed.add(normalized);
    if (claimed.size > 200) {
      const oldest = claimed.values().next().value;
      if (oldest !== undefined) claimed.delete(oldest);
    }
  }, []);
  const markPendingPreparationCreated = useCallback(
    (prepId: string, createdTaskId: string) => {
      const normalized = createdTaskId.trim();
      if (!normalized) return;
      setPendingDownloadPreparations((prev) =>
        stampPendingPreparationCreated(prev, prepId, normalized, Date.now()),
      );
    },
    [],
  );
  const removePendingPreparation = useCallback(
    (prepId: string, claimedTaskId?: string | null) => {
      const explicitClaimed = typeof claimedTaskId === "string" ? claimedTaskId.trim() : "";
      if (explicitClaimed) {
        recordClaimedPreparationTaskId(explicitClaimed);
      }
      setPendingDownloadPreparations((prev) => {
        const target = prev.find((item) => item.id === prepId);
        const derivedClaimed =
          explicitClaimed ||
          (typeof target?.createdTaskId === "string" ? target.createdTaskId.trim() : "");
        if (derivedClaimed) {
          recordClaimedPreparationTaskId(derivedClaimed);
        }
        const remaining = prev.filter((item) => item.id !== prepId);
        if (!derivedClaimed || remaining.length === 0) {
          return remaining;
        }
        return remaining.map((item) => {
          if (item.status !== "preparing") return item;
          const existing = Array.isArray(item.baselineTaskIds) ? item.baselineTaskIds : [];
          if (existing.includes(derivedClaimed)) return item;
          return {
            ...item,
            baselineTaskIds: [...existing, derivedClaimed],
          };
        });
      });
    },
    [recordClaimedPreparationTaskId],
  );
  const latestC1TasksRef = React.useRef<readonly ApplicationTask[]>(c1Tasks);
  latestC1TasksRef.current = c1Tasks;
  const snapshotBaselineTaskIds = useCallback(
    (): readonly string[] => latestC1TasksRef.current.map((task) => task.task_id),
    [],
  );
  const visiblePendingDownloadPreparations = useMemo(() => {
    if (pendingDownloadPreparations.length === 0 || c1Tasks.length === 0) {
      return pendingDownloadPreparations;
    }
    const existingTaskIds = new Set(c1Tasks.map((task) => task.task_id));
    return pendingDownloadPreparations.filter((item) => {
      if (item.status !== "preparing") return true;
      const explicitTaskId = typeof item.createdTaskId === "string" ? item.createdTaskId.trim() : "";
      return !explicitTaskId || !existingTaskIds.has(explicitTaskId);
    });
  }, [pendingDownloadPreparations, c1Tasks]);
  const hasPreparingDownloadCards = pendingDownloadPreparations.some((item) => item.status === "preparing");
  useEffect(() => {
    if (pendingDownloadPreparations.length === 0) {
      claimedPreparationTaskIdsRef.current.clear();
      return;
    }
    if (!hasPreparingDownloadCards || c1Tasks.length === 0) return;
    setPendingDownloadPreparations((prev) =>
      reconcilePendingPreparations(prev, c1Tasks, claimedPreparationTaskIdsRef.current),
    );
  }, [c1Tasks, hasPreparingDownloadCards, pendingDownloadPreparations]);
  useEffect(() => {
    const stamped = pendingDownloadPreparations.filter(
      (item) => item.status === "preparing" && typeof item.createdTaskId === "string" && item.createdTaskId.trim().length > 0,
    );
    if (stamped.length === 0) return;
    const now = Date.now();
    let minRemaining = PREPARATION_CREATED_FALLBACK_TIMEOUT_MS;
    const expiredIds: string[] = [];
    for (const item of stamped) {
      const started = typeof item.createdTaskAtMs === "number" ? item.createdTaskAtMs : now;
      const elapsed = now - started;
      if (elapsed >= PREPARATION_CREATED_FALLBACK_TIMEOUT_MS) {
        expiredIds.push(item.id);
      } else {
        minRemaining = Math.min(minRemaining, PREPARATION_CREATED_FALLBACK_TIMEOUT_MS - elapsed);
      }
    }
    if (expiredIds.length > 0) {
      for (const id of expiredIds) {
        removePendingPreparation(id);
      }
      return;
    }
    const timer = window.setTimeout(() => {
      const cutoff = Date.now();
      setPendingDownloadPreparations((prev) =>
        prev.filter((item) => {
          if (item.status !== "preparing" || !item.createdTaskId?.trim()) return true;
          const started = typeof item.createdTaskAtMs === "number" ? item.createdTaskAtMs : cutoff;
          return cutoff - started < PREPARATION_CREATED_FALLBACK_TIMEOUT_MS;
        }),
      );
    }, Math.max(50, minRemaining));
    return () => window.clearTimeout(timer);
  }, [pendingDownloadPreparations, removePendingPreparation]);
  const batchPageInFlightRef = React.useRef<boolean>(false);
  const rowRefreshGenerationRef = React.useRef(0);
  const pollerRef = React.useRef<UnifiedPoller | null>(null);
  const activeSearchIdRef = React.useRef<string | null>(null);
  const searchRequestsRef = React.useRef(new Map<string, UnifiedSearchRequest>());
  const [batchSearchRequests, setBatchSearchRequests] = React.useState(() => new Map<string, UnifiedSearchRequest>());

  const applyFirstBatchPage = useCallback((page: BatchPageResult) => {
    if (displayedBatchRef.current !== page.batch_id) {
      checkedScenesRef.current.clear();
      setCheckedSceneIds(new Set());
      setAllMatchingSelected(false);
      setExcludedSceneIds(new Set());
      setSelectedSceneId(null);
      setDownloadConfirmationDraft(null);
      setLandsatDownloadRequest(null);
      setOpticalAoiClipSession(null);
      setPendingRetryAction(null);
      setInlineLoginError(null);
      setCreatingItemIds(new Set());
      setDownloadBusy(false);
      setBatchCreating(false);
    }
    setNonBatchScenesActive(false);
    displayedBatchRef.current = page.batch_id;
    setTaskOutcomeNotice(null);
    setInlineToolResult(null);
    rowRefreshGenerationRef.current += 1;
    loadMoreGenerationRef.current += 1;
    geodataResultVersionRef.current += 1;
    loadMoreInFlightRef.current = false;
    setScenes(page.scenes);
    setBatchTotalCount(page.total_count);
    setLoadingMore(false);
    setLoadMoreError(null);
    setSourceViewLoading(false);
    setSourceViewError(null);
    setPageWaitingAt(null);
    setBatchDelivery(deliveryFromPage(page));
    const nextRows = new Map<string, RowTaskState>();
    for (const row of page.rows) nextRows.set(row.item_id, row);
    setRowStates(nextRows);
    // Keep coexisting multi-source batch entries synchronized when a search completes
    // (update matching resource slot in place preserving color, or append a new capsule).
    if (!switchingMultiSourceBatchRef.current && workbenchMultiBatchesRef.current.length >= 2) {
      const targetResId = activeResourceIdRef.current;
      const prevList = workbenchMultiBatchesRef.current;
      const matchIdx = findMatchingMultiSourceBatchIndex(
        prevList,
        page.batch_id,
        targetResId,
        activeWorkbenchMultiBatchIdRef.current,
      );
      if (matchIdx >= 0) {
        const oldEntry = prevList[matchIdx];
        const nextList = prevList.map((b, idx) =>
          idx === matchIdx
            ? {
                ...b,
                batchId: page.batch_id,
                revision: page.revision,
                scenes: page.scenes,
                totalCount: Math.max(page.total_count, page.scenes.length),
                rowStates: nextRows,
                updatedAtMs: Date.now(),
              }
            : b
        );
        workbenchMultiBatchesRef.current = nextList;
        setWorkbenchMultiBatches(nextList);
        if (activeWorkbenchMultiBatchIdRef.current === oldEntry.batchId) {
          activeWorkbenchMultiBatchIdRef.current = page.batch_id;
          setActiveWorkbenchMultiBatchId(page.batch_id);
        }
      } else if (page.scenes.length > 0 || page.total_count > 0) {
        const newLabel =
          canonicalAgentDatasetShortName(targetResId, page.scenes, agentSourceNames) ||
          targetResId;
        const appended: WorkbenchMultiSourceBatch = {
          batchId: page.batch_id,
          resourceId: targetResId,
          sourceLabel: newLabel,
          revision: page.revision,
          scenes: page.scenes,
          totalCount: Math.max(page.total_count, page.scenes.length),
          rowStates: nextRows,
          visible: true,
          color: pickNextMultiSourceBatchColor(prevList.map((b) => b.color)),
          searchParams: inferSearchParamsFromSyncedScenes(targetResId, page.scenes),
          updatedAtMs: Date.now(),
        };
        const nextList = [...prevList, appended];
        workbenchMultiBatchesRef.current = nextList;
        setWorkbenchMultiBatches(nextList);
        activeWorkbenchMultiBatchIdRef.current = page.batch_id;
        setActiveWorkbenchMultiBatchId(page.batch_id);
      }
    }
  }, [agentSourceNames]);

  // Populate scenes produced by direct open-geodata or GEE routes without a backend batch.
  const activateNonBatchSceneList = useCallback((nextScenes: SceneRow[]) => {
    if (syncedAgentWorkbenchBatchRef.current?.resourceId === activeResourceIdRef.current) {
      syncedAgentWorkbenchBatchRef.current = null;
    }
    geodataResultVersionRef.current += 1;
    sourceViewReadRevisionRef.current += 1;
    setNonBatchScenesActive(true);
    displayedBatchRef.current = null;
    checkedScenesRef.current.clear();
    setCheckedSceneIds(new Set());
    setAllMatchingSelected(false);
    setExcludedSceneIds(new Set());
    setScenes(nextScenes);
    setBatchTotalCount(nextScenes.length);
    setBatchDelivery(null);
    setPageWaitingAt(null);
    setLoadingMore(false);
    setLoadMoreError(null);
    setSourceViewLoading(false);
    setSourceViewError(null);
    setSelectedSceneId(nextScenes[0]?.scene_id ?? null);
  }, [setNonBatchScenesActive]);

  const captureStaleRetirementContext = useCallback((resourceId: string) => {
    const cutoffAt = new Date().toISOString();
    const prevView = sourceViewsRef.current.find((view) => view.resource_id === resourceId);
    const clearedEntry = clearedSourceBatchesRef.current.get(resourceId);
    const clearedBatchId = clearedEntry
      ? clearedEntry.slice(0, clearedEntry.lastIndexOf(":"))
      : null;
    return {
      expectedBatchId: prevView?.batch_id ?? clearedBatchId ?? null,
      cutoffAt,
    };
  }, []);

  const retireStaleSourceViewForResource = useCallback(
    async (
      resourceId: string,
      options?: { expectedBatchId?: string | null; cutoffAt?: string | null },
    ): Promise<{ ok: boolean; retired: boolean; errorMessage?: string }> => {
      if (syncedAgentWorkbenchBatchRef.current?.resourceId === resourceId) {
        syncedAgentWorkbenchBatchRef.current = null;
      }
      sourceViewReadRevisionRef.current += 1;
      const prevView = sourceViewsRef.current.find((view) => view.resource_id === resourceId);
      const clearedEntry = clearedSourceBatchesRef.current.get(resourceId);
      const clearedBatchId = clearedEntry
        ? clearedEntry.slice(0, clearedEntry.lastIndexOf(":"))
        : null;
      const expectedBatchId = options?.expectedBatchId ?? prevView?.batch_id ?? clearedBatchId ?? null;
      const prevRevision = prevView?.revision ?? 0;
      const provisionalClearedKey =
        expectedBatchId && !prevView?.pending_request_id
          ? `${expectedBatchId}:${prevRevision}`
          : null;

      if (provisionalClearedKey) {
        // Keep client-side navigation protected until backend confirms or declines retirement.
        clearedSourceBatchesRef.current.set(resourceId, provisionalClearedKey);
      }

      if (expectedBatchId && !prevView?.pending_request_id) {
        const updateViews = (views: SourceView[]): SourceView[] =>
          views.map((view) =>
            view.resource_id === resourceId &&
            !view.pending_request_id &&
            view.batch_id === expectedBatchId
              ? {
                  ...view,
                  batch_id: null,
                  item_count: 0,
                  searched_at: null,
                  last_error: null,
                }
              : view,
          );
        sourceViewsRef.current = updateViews(sourceViewsRef.current);
        setSourceViews((prev) => updateViews(prev));
        agentKnownSourceViewsRef.current = updateViews(agentKnownSourceViewsRef.current);
      }

      try {
        const retired = await retireSourceView(resourceId, {
          expectedBatchId,
          cutoffAt: options?.cutoffAt ?? null,
        });
        if (retired === false) {
          if (
            provisionalClearedKey &&
            clearedSourceBatchesRef.current.get(resourceId) === provisionalClearedKey
          ) {
            clearedSourceBatchesRef.current.delete(resourceId);
          }
          const reconcileRevision = ++sourceViewReadRevisionRef.current;
          try {
            const rawViews = await getSourceViews({ fresh: true });
            if (reconcileRevision === sourceViewReadRevisionRef.current) {
              agentKnownSourceViewsRef.current = rawViews;
              agentKnownSourceViewsInitializedRef.current = true;
              const visibleViews = filterVisibleSourceViews(rawViews);
              sourceViewsRef.current = visibleViews;
              setSourceViews(visibleViews);
            }
          } catch (reconcileError) {
            console.warn("[DesktopWorkbench] Failed to reconcile declined source-view retirement:", {
              resourceId,
              expectedBatchId,
              error: formatBridgeErrorValue(reconcileError) || String(reconcileError),
            });
          }
          return { ok: true, retired: false };
        }
        if (nonBatchScenesActiveRef.current || activeResourceIdRef.current !== resourceId) {
          clearedSourceBatchesRef.current.delete(resourceId);
        }
        sourceViewReadRevisionRef.current += 1;
        return { ok: true, retired: true };
      } catch (error) {
        const detail = formatBridgeErrorValue(error);
        console.warn("[DesktopWorkbench] Failed to persist retired stale source view:", {
          resourceId,
          expectedBatchId,
          error: detail || String(error),
        });
        if (provisionalClearedKey) {
          clearedSourceBatchesRef.current.set(resourceId, provisionalClearedKey);
        }
        const noticeText = detail && detail !== "[object Object]"
          ? `${translate("mapWorkbench.desktop.actionFailed")}（${detail}）`
          : translate("mapWorkbench.desktop.actionFailed");
        if (activeResourceIdRef.current === resourceId) {
          setTaskOutcomeNotice({ tone: "danger", text: noticeText });
        }
        return { ok: false, retired: false, errorMessage: noticeText };
      }
    },
    [translate, filterVisibleSourceViews],
  );

  // Persist dedicated / non-batch search results (such as NISAR L-Band `nisar_products`
  // and S-Band `bhoonidhi_sband_products`) into `search_batches` + `source_views` so
  // switching sources and restarting both restore the latest results immediately.
  // Falls back to PR #92's stale-view retirement when empty, unavailable, or on failure.
  const persistOrRetireNonBatchSourceView = useCallback(
    async (
      resourceId: string,
      mappedScenes: SceneRow[],
      options: {
        providerId: string;
        aoiName?: string | null;
        aoiGeojson?: Record<string, unknown> | null;
        query?: Record<string, unknown>;
        remoteTotal?: number | null;
        expectedBatchId?: string | null;
        cutoffAt?: string | null;
      },
    ): Promise<{ ok: boolean; retired: boolean; persisted?: boolean; errorMessage?: string }> => {
      if (mappedScenes.length > 0) {
        const persistReadRevision = ++sourceViewReadRevisionRef.current;
        try {
          const outcome = await recordSourceViewBatch({
            resource_id: resourceId,
            aoi_name: options.aoiName ?? null,
            aoi_geojson: options.aoiGeojson ?? null,
            query: options.query ?? {},
            candidates: mappedScenes
              .slice(0, 2000)
              .map((sc) => sceneRowToSnapshotItem(sc, options.providerId)),
            remote_total:
              typeof options.remoteTotal === "number" && Number.isFinite(options.remoteTotal)
                ? options.remoteTotal
                : mappedScenes.length,
            expected_batch_id: options.expectedBatchId ?? null,
            cutoff_at: options.cutoffAt ?? null,
          });
          if (outcome) {
            if (outcome.persisted !== true) {
              // Explicitly declined by backend guard (even when retained view.batch_id is null
              // after retirement): never mark persisted and never fall through to retire.
              return { ok: true, retired: false, persisted: false };
            }
            const savedView = outcome.view;
            if (savedView.batch_id && persistReadRevision === sourceViewReadRevisionRef.current) {
              suppressedAoiOnlyResourcesRef.current.delete(resourceId);
              if (syncedAgentWorkbenchBatchRef.current?.resourceId === resourceId) {
                syncedAgentWorkbenchBatchRef.current = null;
              }
              clearedSourceBatchesRef.current.delete(resourceId);
              const upsert = (views: SourceView[]): SourceView[] => {
                const exists = views.some((v) => v.resource_id === resourceId);
                return exists
                  ? views.map((v) => (v.resource_id === resourceId ? savedView : v))
                  : [...views, savedView];
              };
              const nextKnown = upsert(agentKnownSourceViewsRef.current);
              agentKnownSourceViewsRef.current = nextKnown;
              agentKnownSourceViewsInitializedRef.current = true;
              const nextVisible = filterVisibleSourceViews(upsert(sourceViewsRef.current));
              sourceViewsRef.current = nextVisible;
              setSourceViews(nextVisible);
              // Keep coexisting multi-source capsules in sync for dedicated NISAR/OpenGeodata/GEE searches.
              if (workbenchMultiBatchesRef.current.length >= 2) {
                const prevList = workbenchMultiBatchesRef.current;
                const matchIdx = findMatchingMultiSourceBatchIndex(
                  prevList,
                  savedView.batch_id,
                  resourceId,
                  activeWorkbenchMultiBatchIdRef.current,
                );
                const nextTotal = Math.max(
                  typeof options.remoteTotal === "number" && Number.isFinite(options.remoteTotal)
                    ? options.remoteTotal
                    : mappedScenes.length,
                  mappedScenes.length
                );
                if (matchIdx >= 0) {
                  const oldEntry = prevList[matchIdx];
                  const nextList = prevList.map((b, idx) =>
                    idx === matchIdx
                      ? {
                          ...b,
                          batchId: savedView.batch_id!,
                          revision: savedView.revision ?? 0,
                          scenes: mappedScenes,
                          totalCount: nextTotal,
                          updatedAtMs: Date.now(),
                        }
                      : b
                  );
                  workbenchMultiBatchesRef.current = nextList;
                  setWorkbenchMultiBatches(nextList);
                  if (activeWorkbenchMultiBatchIdRef.current === oldEntry.batchId || activeResourceIdRef.current === resourceId) {
                    activeWorkbenchMultiBatchIdRef.current = savedView.batch_id!;
                    setActiveWorkbenchMultiBatchId(savedView.batch_id!);
                  }
                } else {
                  const appended: WorkbenchMultiSourceBatch = {
                    batchId: savedView.batch_id!,
                    resourceId,
                    sourceLabel:
                      canonicalAgentDatasetShortName(resourceId, mappedScenes, agentSourceNames) ||
                      resourceId,
                    revision: savedView.revision ?? 0,
                    scenes: mappedScenes,
                    totalCount: nextTotal,
                    rowStates: new Map(),
                    visible: true,
                    color: pickNextMultiSourceBatchColor(prevList.map((b) => b.color)),
                    searchParams: inferSearchParamsFromSyncedScenes(resourceId, mappedScenes),
                    updatedAtMs: Date.now(),
                  };
                  const nextList = [...prevList, appended];
                  workbenchMultiBatchesRef.current = nextList;
                  setWorkbenchMultiBatches(nextList);
                  activeWorkbenchMultiBatchIdRef.current = savedView.batch_id!;
                  setActiveWorkbenchMultiBatchId(savedView.batch_id!);
                }
              }
            }
            return { ok: true, retired: false, persisted: true };
          }
        } catch (persistErr) {
          console.warn("[DesktopWorkbench] Failed to persist non-batch source view batch; falling back to retire:", {
            resourceId,
            error: formatBridgeErrorValue(persistErr) || String(persistErr),
          });
        }
      }
      return retireStaleSourceViewForResource(resourceId, {
        expectedBatchId: options.expectedBatchId,
        cutoffAt: options.cutoffAt,
      });
    },
    [filterVisibleSourceViews, retireStaleSourceViewForResource],
  );

  // Drop the old source immediately, before any request for the next source.
  const beginResultTransition = useCallback((preserveDownloadConfirmation = false) => {
    sourceSwitchGenerationRef.current += 1;
    searchRunTokenRef.current += 1;
    sourceViewReadRevisionRef.current += 1;
    searchingRef.current = false;
    geodataResultVersionRef.current += 1;
    geePreviewGenerationRef.current += 1;
    activeSearchOwnerRef.current = 0;
    setSearching(false);
    lastCompletedGeodataSearchRef.current = null;
    rowRefreshGenerationRef.current += 1;
    loadMoreGenerationRef.current += 1;
    loadMoreInFlightRef.current = false;
    setNonBatchScenesActive(false);
    displayedBatchRef.current = null;
    checkedScenesRef.current.clear();
    setScenes([]);
    setBatchTotalCount(0);
    setBatchDelivery(null);
    setRowStates(new Map());
    setSelectedSceneId(null);
    setCheckedSceneIds(new Set());
    setAllMatchingSelected(false);
    setExcludedSceneIds(new Set());
    setLoadingMore(false);
    setLoadMoreError(null);
    setSourceViewLoading(true);
    setSourceViewError(null);
    setSearchError(null);
    setFailoverBanner(null);
    setGeodataRasterOverlay(null);
    setInlineToolResult(null);
    setTaskOutcomeNotice(null);
    setPageWaitingAt(null);
    if (!preserveDownloadConfirmation) setDownloadConfirmationDraft(null);
    setLandsatDownloadRequest(null);
    setOpticalAoiClipSession(null);
    setPendingRetryAction(null);
    setInlineLoginError(null);
    setCreatingItemIds(new Set());
    setDownloadBusy(false);
    setBatchCreating(false);
  }, []);

  const advanceScientificModeGeneration = useCallback((nextMode: typeof scientificMode) => {
    modeSwitchGenerationRef.current += 1;
    searchRunTokenRef.current += 1;
    geePreviewGenerationRef.current += 1;
    searchingRef.current = false;
    setSearching(false);
    scientificModeRef.current = nextMode;
  }, []);

  const resetStaleBatchForResource = useCallback((resourceId: string) => {
    if (syncedAgentWorkbenchBatchRef.current?.resourceId === resourceId) {
      syncedAgentWorkbenchBatchRef.current = null;
    }
    sourceViewReadRevisionRef.current += 1;
    const currView = sourceViewsRef.current.find((view) => view.resource_id === resourceId);
    if (currView?.batch_id) {
      clearedSourceBatchesRef.current.set(
        resourceId,
        `${currView.batch_id}:${currView.revision ?? 0}`,
      );
    }
    const nextViews = sourceViewsRef.current.filter((view) => view.resource_id !== resourceId);
    sourceViewsRef.current = nextViews;
    setSourceViews(nextViews);
    if (loadingBatchRef.current?.resourceId === resourceId) {
      loadingBatchRef.current = null;
      setLoadingBatch(null);
    }
    if (activeResourceIdRef.current === resourceId) {
      displayedBatchRef.current = null;
      checkedScenesRef.current.clear();
      setScenes([]);
      setBatchTotalCount(0);
      setBatchDelivery(null);
      setRowStates(new Map());
      setSelectedSceneId(null);
      setCheckedSceneIds(new Set());
      setAllMatchingSelected(false);
      setExcludedSceneIds(new Set());
      setLoadingMore(false);
      setLoadMoreError(null);
    }
  }, []);

  const handleClearResults = useCallback(() => {
    if (syncedAgentWorkbenchBatchRef.current?.resourceId === activeResourceId) {
      syncedAgentWorkbenchBatchRef.current = null;
    }
    const currView = sourceViewsRef.current.find((view) => view.resource_id === activeResourceId);
    const priorDisplayedBatchId = displayedBatchRef.current;
    if (currView?.batch_id) {
      clearedSourceBatchesRef.current.set(
        activeResourceId,
        `${currView.batch_id}:${currView.revision ?? 0}`,
      );
    }
    beginResultTransition();
    setSourceViewLoading(false);
    const nextViews = sourceViewsRef.current.filter((view) => view.resource_id !== activeResourceId);
    sourceViewsRef.current = nextViews;
    setSourceViews(nextViews);
    setSearchProgress((prev) =>
      prev?.resource_id === activeResourceId ? null : prev,
    );
    const clearedBatchId = currView?.batch_id ?? activeWorkbenchMultiBatchIdRef.current ?? priorDisplayedBatchId;
    if (clearedBatchId) {
      removeResultBatchViewState(workbenchBatchViewKey(clearedBatchId));
    }
    if (clearedBatchId && workbenchMultiBatchesRef.current.length >= 2) {
      const hasExactCleared = workbenchMultiBatchesRef.current.some((b) => b.batchId === clearedBatchId);
      const remaining = workbenchMultiBatchesRef.current.filter((b) =>
        hasExactCleared ? b.batchId !== clearedBatchId : b.resourceId !== activeResourceId
      );
      if (remaining.length <= 1) {
        workbenchMultiBatchesRef.current = [];
        setWorkbenchMultiBatches([]);
        activeWorkbenchMultiBatchIdRef.current = null;
        setActiveWorkbenchMultiBatchId(null);
      } else {
        workbenchMultiBatchesRef.current = remaining;
        setWorkbenchMultiBatches(remaining);
        activeWorkbenchMultiBatchIdRef.current = null;
        setActiveWorkbenchMultiBatchId(null);
      }
    }
    if (loadingBatchRef.current?.resourceId === activeResourceId) {
      loadingBatchRef.current = null;
      setLoadingBatch(null);
    }
  }, [activeResourceId, beginResultTransition]);

  // The batch shown for a source: the loading batch of its running search,
  // else its frozen source view.
  const batchFor = useCallback((resourceId: string): { batch_id: string; revision: number } | null => {
    const loading = loadingBatchRef.current;
    if (loading && loading.resourceId === resourceId) {
      return { batch_id: loading.batchId, revision: 0 };
    }
    const view = sourceViewsRef.current.find((candidate) => candidate.resource_id === resourceId);
    return view?.batch_id ? { batch_id: view.batch_id, revision: view.revision ?? 0 } : null;
  }, []);

  const clearManualAoiSearchState = useCallback((preserveDownloadConfirmation = false) => {
    syncedAgentWorkbenchBatchRef.current = null;
    const pendingReqId = activeSearchIdRef.current;
    if (pendingReqId) {
      activeSearchIdRef.current = null;
      void cancelCatalogSearch(pendingReqId).catch(() => {});
    }
    pollerRef.current?.stopSearch();
    const batchIdsToClear = new Set<string>();
    const shownBatchId = displayedBatchRef.current;
    if (shownBatchId) batchIdsToClear.add(shownBatchId);
    const curResourceId = activeResourceIdRef.current;
    const activeViewBatchId = batchFor(curResourceId)?.batch_id;
    if (activeViewBatchId) batchIdsToClear.add(activeViewBatchId);
    for (const view of sourceViewsRef.current) {
      if (view.batch_id) {
        clearedSourceBatchesRef.current.set(
          view.resource_id,
          `${view.batch_id}:${view.revision ?? 0}`,
        );
        batchIdsToClear.add(view.batch_id);
      }
    }
    beginResultTransition(preserveDownloadConfirmation);
    setWorkbenchMultiBatches([]);
    workbenchMultiBatchesRef.current = [];
    setActiveWorkbenchMultiBatchId(null);
    activeWorkbenchMultiBatchIdRef.current = null;
    setLastSentinel1Snapshot(null);
    setSourceViewLoading(false);
    setCancellingSearch(false);
    sourceViewsRef.current = [];
    setSourceViews([]);
    loadingBatchRef.current = null;
    setLoadingBatch(null);
    setSearchProgress(null);
    if (batchIdsToClear.size > 0) {
      setBatchSearchRequests((prev) => {
        let changed = false;
        for (const bid of batchIdsToClear) {
          if (prev.has(bid)) {
            changed = true;
            break;
          }
        }
        if (!changed) return prev;
        const next = new Map(prev);
        for (const bid of batchIdsToClear) next.delete(bid);
        return next;
      });
    }
  }, [batchFor, beginResultTransition]);

  // The rendered list is sorted separately from the Store's page order. Read
  // every loaded Store page instead of inferring a page from a visible row.
  const readLoadedRowStates = useCallback(async (batchId: string, revision: number) => {
    const resourceId = activeResourceIdRef.current;
    const initialBatch = batchFor(resourceId);
    if (displayedBatchRef.current !== batchId || initialBatch?.batch_id !== batchId
      || initialBatch.revision !== revision) throw new Error("Batch view changed");
    const generation = ++rowRefreshGenerationRef.current;
    const isCurrent = () => {
      const batch = batchFor(resourceId);
      return generation === rowRefreshGenerationRef.current
        && activeResourceIdRef.current === resourceId
        && displayedBatchRef.current === batchId
        && batch?.batch_id === batchId && batch.revision === revision;
    };
    if (!isCurrent()) throw new Error("Batch view changed");
    const expectedLength = scenesRef.current.length;
    const pageGeneration = loadMoreGenerationRef.current;
    // Store permits up to 250 rows per page. Do not expose the extra rows
    // read for the final partial chunk as already loaded in the workbench.
    const refreshPageSize = 250;
    const pageCount = Math.max(1, Math.ceil(expectedLength / refreshPageSize));
    const readRows: RowTaskState[] = [];
    const readScenes: SceneRow[] = [];
    let total: number | undefined;
    let loading = false;
    for (let index = 0; index < pageCount; index += 1) {
      const page = await getBatchPage(batchId, revision, index, refreshPageSize);
      if (!isCurrent() || (total !== undefined && total !== page.total_count)) {
        throw new Error("Batch view changed during row refresh");
      }
      total = page.total_count;
      if (index === 0) loading = page.state === "loading";
      readScenes.push(...page.scenes);
      readRows.push(...page.rows);
    }
    const refreshedScenes = readScenes.slice(0, expectedLength);
    const rows = readRows.slice(0, expectedLength);
    // New IDs can shift an old visible row beyond the prefix whose task
    // states we just read. Reconcile that prefix with the same snapshot.
    if (loading && !loadMoreInFlightRef.current && pageGeneration === loadMoreGenerationRef.current) {
      setScenes((previous) => {
        if (!isCurrent() || loadMoreInFlightRef.current || pageGeneration !== loadMoreGenerationRef.current
          || previous.length !== expectedLength) return previous;
        if (previous.length === refreshedScenes.length
          && previous.every((scene, index) => scene.scene_id === refreshedScenes[index]?.scene_id)) return previous;
        return refreshedScenes;
      });
    }
    return { rows, isCurrent };
  }, [batchFor]);

  const refreshLoadedRowStates = useCallback(async (batchId: string, revision: number) => {
    const { rows, isCurrent } = await readLoadedRowStates(batchId, revision);
    setRowStates((previous) => isCurrent() ? mergeRowStates(previous, rows).next : previous);
  }, [readLoadedRowStates]);

  // Loading pages are ordered by item ID, so newly arrived items can shift
  // earlier offsets. Re-read the prefix and reject a mixed-count snapshot.
  const readBatchPrefix = useCallback(async (batchId: string, revision: number, wanted: number) => {
    const first = await getBatchPage(batchId, revision, 0, RESULT_PAGE_SIZE);
    const pages = Math.ceil(Math.min(Math.max(wanted, 1), first.total_count) / RESULT_PAGE_SIZE);
    const resultScenes = [...first.scenes];
    const rows = [...first.rows];
    for (let index = 1; index < pages; index += 1) {
      const page = await getBatchPage(batchId, revision, index, RESULT_PAGE_SIZE);
      if (page.total_count !== first.total_count) throw new Error("Batch grew during page read");
      resultScenes.push(...page.scenes);
      rows.push(...page.rows);
    }
    return { first, scenes: resultScenes.slice(0, wanted), rows: rows.slice(0, wanted) };
  }, []);

  // Reconcile the loaded prefix against the final frozen order at the seal.
  const refreshSettledBatch = useCallback(async (batchId: string, revision: number, isCurrent: () => boolean) => {
    if (!isCurrent() || displayedBatchRef.current !== batchId) return;
    const resourceId = activeResourceIdRef.current;
    const generation = ++loadMoreGenerationRef.current;
    loadMoreInFlightRef.current = true;
    setLoadingMore(true);
    try {
      const expectedLength = scenesRef.current.length;
      // Finish the partially loaded page at seal so subsequent frozen-page
      // reads start at a page boundary and do not skip the remaining rows.
      const settledLength = Math.ceil(expectedLength / RESULT_PAGE_SIZE) * RESULT_PAGE_SIZE;
      const result = await readBatchPrefix(batchId, revision, settledLength);
      if (!isCurrent() || generation !== loadMoreGenerationRef.current) return;
      const rowGeneration = ++rowRefreshGenerationRef.current;
      const stillShown = () => isCurrent() && generation === loadMoreGenerationRef.current
        && activeResourceIdRef.current === resourceId && displayedBatchRef.current === batchId;
      setScenes((previous) => stillShown() ? result.scenes : previous);
      setBatchDelivery(deliveryFromPage(result.first));
      setBatchTotalCount(result.first.total_count);
      setPageWaitingAt(null);
      setRowStates((previous) => {
        if (!stillShown() || rowGeneration !== rowRefreshGenerationRef.current) return previous;
        const next = new Map(previous);
        for (const row of result.rows) next.set(row.item_id, row);
        return next;
      });
    } finally {
      if (generation === loadMoreGenerationRef.current) {
        loadMoreInFlightRef.current = false;
        setLoadingMore(false);
      }
    }
  }, [readBatchPrefix]);

  // 任务总览订阅：外壳挂载即订阅，持续 1s 轮询，不随抽屉/页面开合或已知活动任务空闲停
  useEffect(() => {
    let mounted = true;
    const taskRowSyncer = createTaskRowSyncer({
      getActiveBatch: () => {
        const batch = batchFor(activeResourceIdRef.current);
        return batch && displayedBatchRef.current === batch.batch_id
          ? { batchId: batch.batch_id, revision: batch.revision } : null;
      },
      getBatchPage: async (batchId, revision) => {
        const result = await readLoadedRowStates(batchId, revision);
        if (!result.isCurrent()) throw new Error("Batch view changed");
        return { rows: result.rows };
      },
      setRowStates: (updater) => {
        const generation = rowRefreshGenerationRef.current;
        setRowStates((previous) => mounted && generation === rowRefreshGenerationRef.current
          ? updater(previous) : previous);
      },
      mergeRowStates,
      batchPageInFlightRef,
      isMounted: () => mounted,
    });

    const handleTaskSnapshot = (list: ApplicationTask[]) => {
      if (!mounted) return;
      if (
        !hasBaselinedTasksRef.current ||
        taskSnapshotChanged(prevC1TasksRef.current, list)
      ) {
        setC1Tasks(list);
      }
      // 非空活动状态是全部停止的唯一依据，任务集合变化后必须重读 (C1 规则 12)
      const signature = taskListSignature(list);
      if (signature !== taskListSignatureRef.current) {
        taskListSignatureRef.current = signature;
        void refreshAgentActivityStatus();
      }
      if (!hasBaselinedTasksRef.current) {
        hasBaselinedTasksRef.current = true;
        prevC1TasksRef.current = list;
      } else {
        const prevTasks = prevC1TasksRef.current;
        prevC1TasksRef.current = list;
        const newEvents = deriveTaskEvents(prevTasks, list);
        if (newEvents.length > 0) {
          setNotificationState((prev) => {
            const next = mergeNotificationEvents(prev, newEvents);
            if (!isFixtureBackend()) {
              writeNotificationState(shellStorage, next);
            }
            return next;
          });
        }
      }

      void taskRowSyncer.syncOnTaskSnapshot(list, {
        drawerOpen: downloadDrawerOpenRef.current,
      });
    };

    const unsubscribe = taskOverviewSource.subscribe(handleTaskSnapshot);

    return () => {
      mounted = false;
      unsubscribe();
    };
  }, [taskOverviewSource, readLoadedRowStates, batchFor]);

  // 检索进度轮询器：检索 250ms，终态自动停止
  useEffect(() => {
    let mounted = true;
    let polling = false;
    let consecutivePollErrors = 0;
    let consecutiveSettlementErrors = 0;
    let trackedErrorReqId: string | null = null;
    const MAX_SEARCH_POLL_RETRIES = 5;

    const poller = new UnifiedPoller({
      onPollSearch: async () => {
        const reqId = activeSearchIdRef.current;
        if (!reqId || polling) return;
        if (trackedErrorReqId !== reqId) {
          trackedErrorReqId = reqId;
          consecutivePollErrors = 0;
          consecutiveSettlementErrors = 0;
        }
        polling = true;
        const isCurrent = () => mounted && activeSearchIdRef.current === reqId
          && activeResourceIdRef.current === activeResourceId;
        let inTerminalSettlement = false;
        let lastPolledResourceId: string | null = null;
        let preserveTerminalFailureMessage = false;
        try {
          const p = await getSearchProgress(reqId);
          lastPolledResourceId = p.resource_id;
          if (!isCurrent()) return;
          if (!p.terminal) {
            consecutivePollErrors = 0;
          }
          setSearchProgress(p);
          if (p.resource_id === activeResourceIdRef.current && (!p.terminal || p.stage === "done")) setSearchError(null);
          // #22 B slice 5: once page 1 is readable the loading batch is shown
          // and keeps growing; arrived rows can be checked and downloaded.
          const live = loadingBatchOf(p, activeResourceId);
          if (live) {
            setBatchDelivery((previous) => deliveryFromProgress(previous, p));
            if (loadingBatchRef.current?.batchId !== live.batchId) {
              const next = { resourceId: activeResourceId, ...live };
              const liveReadRevision = ++sourceViewReadRevisionRef.current;
              const page = await getBatchPage(live.batchId, 0, 0, RESULT_PAGE_SIZE);
              if (!isCurrent() || liveReadRevision !== sourceViewReadRevisionRef.current) return;
              loadingBatchRef.current = next;
              setLoadingBatch(next);
              applyFirstBatchPage(page);
              setSelectedSceneId(null);
              setCheckedSceneIds(new Set());
              setAllMatchingSelected(false);
              setExcludedSceneIds(new Set());
            } else if (
              pageWaitingAtRef.current !== null
              && (p.loaded_count ?? 0) > pageWaitingAtRef.current
            ) {
              setPageWaitingAt(null);
            }
          }
          if (p.terminal) {
            inTerminalSettlement = true;
            poller.stopSearch();
            const sourceViewRevision = ++sourceViewReadRevisionRef.current;
            settlementActiveReqRef.current = reqId;
            try {
              const shownLoading = loadingBatchRef.current;
              const settleShownBatch = async (views: SourceView[]) => {
                if (!isCurrent() || sourceViewRevision !== sourceViewReadRevisionRef.current) return;
                sourceViewsRef.current = views;
                const currView = views.find((v) => v.resource_id === p.resource_id);
                if (!currView?.batch_id) return;
                const frozenRequest = searchRequestsRef.current.get(reqId);
                if (frozenRequest && (!p.batch_id || currView.batch_id === p.batch_id)) {
                  const targetBatchId = currView.batch_id;
                  setBatchSearchRequests((prev) => {
                    const next = new Map(prev);
                    next.set(targetBatchId, frozenRequest);
                    return next;
                  });
                  searchRequestsRef.current.delete(reqId);
                }
                if (
                  !isCurrent() ||
                  activeResourceIdRef.current !== p.resource_id ||
                  sourceViewRevision !== sourceViewReadRevisionRef.current ||
                  (p.batch_id && currView.batch_id !== p.batch_id)
                ) {
                  return;
                }
                if (shownLoading?.batchId === currView.batch_id) {
                  await refreshSettledBatch(
                    currView.batch_id,
                    currView.revision ?? 0,
                    () =>
                      isCurrent() &&
                      activeResourceIdRef.current === p.resource_id &&
                      sourceViewRevision === sourceViewReadRevisionRef.current,
                  );
                  return;
                }
                const page = await getBatchPage(currView.batch_id, currView.revision ?? 0);
                if (
                  !isCurrent() ||
                  activeResourceIdRef.current !== p.resource_id ||
                  sourceViewRevision !== sourceViewReadRevisionRef.current
                ) {
                  return;
                }
                applyFirstBatchPage(page);
              };
              const refreshAndSettleTerminal = async (settleBatch: boolean) => {
                if (settleBatch) {
                  suppressedAoiOnlyResourcesRef.current.delete(p.resource_id);
                  if (syncedAgentWorkbenchBatchRef.current?.resourceId === p.resource_id) {
                    syncedAgentWorkbenchBatchRef.current = null;
                  }
                }
                const rawViews = await getSourceViews({ fresh: true });
                if (!isCurrent() || sourceViewRevision !== sourceViewReadRevisionRef.current) return;
                agentKnownSourceViewsRef.current = rawViews;
                agentKnownSourceViewsInitializedRef.current = true;
                const views = filterVisibleSourceViews(rawViews);
                sourceViewsRef.current = views;
                setSourceViews(views);
                if (settleBatch) {
                  await settleShownBatch(views);
                }
              };
              if (p.stage === "done") {
                await refreshAndSettleTerminal(true);
              } else if (p.stage === "cancelled") {
                // #22 B slice 5: rows kept by the cancel stay, marked possibly incomplete.
                await refreshAndSettleTerminal(Boolean(p.batch_id));
              } else if (p.stage === "failed") {
                // The per-code text is more specific than the backend's generic
                // terminal message, so try the code alone first, passing bounded context.
                const byCode = p.error?.code
                  ? formatBridgeErrorValue({ code: p.error.code, context: p.error.message_zh })
                  : "";
                if (p.resource_id === activeResourceIdRef.current) {
                  const isOpticalFailover =
                    p.resource_id === "science.sentinel-2.l2a.v1" ||
                    p.resource_id === "science.sentinel-2.l1c.v1" ||
                    p.resource_id === "science.landsat.c2-l2.v1";
                  if (isOpticalFailover && trySilentOpticalFallback(p.resource_id)) {
                    // 静默切换备用光学源重试中，暂不暴露失败横幅
                  } else {
                    const reason = byCode && byCode !== "[object Object]"
                      ? byCode
                      : p.error?.message_zh || p.message_zh || translate("mapWorkbench.desktop.searchUnsuccessful");
                    const code = p.error?.code;
                    setSearchError(code?.startsWith("ASF") && !reason.includes(code) ? `[${code}] ${reason}` : reason);
                    preserveTerminalFailureMessage = true;
                    if (!p.batch_id) {
                      resetStaleBatchForResource(p.resource_id);
                    }
                  }
                }
                await refreshAndSettleTerminal(Boolean(p.batch_id));
              }
              if (isCurrent()) {
                consecutivePollErrors = 0;
                consecutiveSettlementErrors = 0;
                setSearching(false);
                activeSearchIdRef.current = null;
                loadingBatchRef.current = null;
                setLoadingBatch(null);
              }
            } finally {
              if (settlementActiveReqRef.current === reqId) {
                settlementActiveReqRef.current = null;
              }
            }
          }
        } catch (error) {
          if (!isCurrent()) return;
          if (inTerminalSettlement) {
            consecutiveSettlementErrors += 1;
          } else {
            consecutivePollErrors += 1;
          }
          console.warn("Search progress or result refresh error:", error);
          const targetResource =
            lastPolledResourceId ?? searchRequestsRef.current.get(reqId)?.resource_id;
          if (!preserveTerminalFailureMessage && targetResource === activeResourceIdRef.current) {
            setSearchError(translate("mapWorkbench.desktop.loadMoreFailed"));
          }
          const retryCount = inTerminalSettlement
            ? consecutiveSettlementErrors
            : consecutivePollErrors;
          if (retryCount >= MAX_SEARCH_POLL_RETRIES) {
            poller.stopSearch();
            setSearching(false);
            activeSearchIdRef.current = null;
            loadingBatchRef.current = null;
            setLoadingBatch(null);
            searchRequestsRef.current.delete(reqId);
          } else {
            poller.startSearch(reqId);
          }
        } finally {
          polling = false;
        }
      },
    });

    pollerRef.current = poller;
    if (activeSearchIdRef.current) poller.startSearch(activeSearchIdRef.current);

    return () => {
      mounted = false;
      poller.dispose();
      pollerRef.current = null;
    };
  }, [activeResourceId]);

  const searchRunTokenRef = useRef<number>(0);

  // 7. 偏好设置模态窗
  const [settingsCategory, setSettingsCategoryState] = useState<SettingsCategory | undefined>(() => {
    if (typeof window !== "undefined" && import.meta.env.DEV) {
      const match = window.location.hash.match(/#settings=([a-z_]+)/);
      if (match) {
        return normalizeSettingsCategory(match[1]);
      }
    }
    return readLastSettingsCategory();
  });
  const setSettingsCategory = useCallback((next: SettingsCategory | undefined) => {
    if (next) {
      const normalized = normalizeSettingsCategory(next);
      rememberSettingsCategory(normalized);
      setSettingsCategoryState(normalized);
      return;
    }
    setSettingsCategoryState(undefined);
  }, []);
  const [settingsOpen, setSettingsOpen] = useState(() => {
    if (typeof window === "undefined") return false;
    return window.location.hash.includes("settings");
  });

  useEffect(() => {
    if (!import.meta.env.DEV || typeof window === "undefined") return;
    const handleHashChange = () => {
      const hash = window.location.hash;
      if (hash.includes("settings")) {
        setSettingsOpen(true);
        const match = hash.match(/#settings=([a-z_]+)/);
        if (match) {
          setSettingsCategory(normalizeSettingsCategory(match[1]));
        }
      }
    };
    window.addEventListener("hashchange", handleHashChange);
    return () => window.removeEventListener("hashchange", handleHashChange);
  }, [setSettingsCategory]);

  const prevRouteRef = React.useRef<ShellRoute>(route);
  useEffect(() => {
    if (prevRouteRef.current === "settings" && route !== "settings") {
      setSettingsOpen(false);
    }
    if (route === "settings") {
      setSettingsOpen(true);
    }
    prevRouteRef.current = route;
  }, [route]);
  const [creds, setCreds] = useState<any>(null);
  const [storageRootPath, setStorageRootPath] = useState<string>("");
  const storageRootPathRef = useRef<string>("");
  storageRootPathRef.current = storageRootPath;
  const [sarDownloadPolicy, setSarDownloadPolicy] = useState<SarDownloadPolicySettings | null>(null);
  const sarDownloadPolicyRef = useRef<SarDownloadPolicySettings | null>(null);
  sarDownloadPolicyRef.current = sarDownloadPolicy;
  const [, setDemConcurrency] = useState<number>(2);
  const [savingConcurrency, setSavingConcurrency] = useState<boolean>(false);
  const showSavingConcurrency = useDelayedFlag(savingConcurrency);

  // 初始加载：委托给纯注入模块 startupLoad，承载一次性守卫、StrictMode 双挂载容忍、active 丢弃与各加载器错误隔离
  const startupEffect = useMemo(
    () =>
      createStartupEffect({
        listSources,
        getSourceViews: () => {
          startupSourceViewRevisionRef.current = ++sourceViewReadRevisionRef.current;
          return getSourceViews();
        },
        getPreferredActiveResourceId: async () => {
          const fromBridge = await getPreferredActiveResourceId().catch(() => null);
          return fromBridge || readPersistedWorkbenchResourceId();
        },
        onRestoreActiveResourceId: (restoredId) => {
          if (sourceSwitchGenerationRef.current !== 0 || modeSwitchGenerationRef.current !== 0) {
            return;
          }
          startupTargetResourceIdRef.current = restoredId;
          activeResourceIdRef.current = restoredId;
          setActiveResourceId(restoredId);
          setSensor(restoredId);
          const mappedDem = DEM_RESOURCE_ID_TO_CODE[restoredId];
          if (mappedDem) {
            setScientificMode("dem");
            setDemSource(mappedDem);
            setAutoConvertEllipsoid(!restoredId.includes("ellipsoidal") && restoredId !== "dem.nisar-dem.v1");
            setProductType("");
          } else {
            setScientificMode("sar");
            setProductType(restoredId === "science.sentinel-1.standard.v1" ? "SLC" : "");
          }
          const modernFallback = defaultRecentDateRange();
          const dateResolution = resolveDateWindowOnResourceSwitch({
            prevResourceId: "science.sentinel-1.standard.v1",
            nextResourceId: restoredId,
            current: { start: startDateRef.current, end: endDateRef.current },
            savedPreHistorical: preHistoricalDateRangeRef.current,
            fallbackModern: modernFallback,
          });
          preHistoricalDateRangeRef.current = dateResolution.nextSavedPreHistorical;
          if (dateResolution.changed) {
            startDateRef.current = dateResolution.next.start;
            endDateRef.current = dateResolution.next.end;
            setStartDate(dateResolution.next.start);
            setEndDate(dateResolution.next.end);
          }
        },
        getBatchPage: async (batchId, revision, page, pageSize) => {
          const generation = loadMoreGenerationRef.current;
          if (
            sourceSwitchGenerationRef.current !== 0 ||
            startupSourceViewRevisionRef.current !== sourceViewReadRevisionRef.current ||
            activeResourceIdRef.current !== startupTargetResourceIdRef.current
          ) {
            throw new Error("Startup batch view changed");
          }
          const result = await getBatchPage(batchId, revision, page, pageSize);
          if (
            sourceSwitchGenerationRef.current !== 0 ||
            startupSourceViewRevisionRef.current !== sourceViewReadRevisionRef.current ||
            loadMoreGenerationRef.current !== generation ||
            activeResourceIdRef.current !== startupTargetResourceIdRef.current
          ) {
            throw new Error("Startup batch view changed");
          }
          return result;
        },
        getWorkingAoi,
        getCredentialStatus,
        getSarDownloadPolicySettings,
        getDemTaskSettings,
        isDesktopHost: isTauriDesktopHost,
        getFixtureWorkingAoi,
        getFixtureStorageRoot,
        setAvailableSources,
        setSourceViews: (views) => {
          if (startupSourceViewRevisionRef.current !== sourceViewReadRevisionRef.current) {
            return;
          }
          sourceViewsRef.current = views;
          setSourceViews(views);
        },
        setScenes,
        setRowStates,
        setWorkingGeometry,
        setWorkingAoiState,
        setAoiLabel,
        setCreds,
        setStorageRootPath,
        setSarDownloadPolicy,
        setDemConcurrency,
        setPolarizations,
        setBeamModes,
        setLookDirection,
        setBurstStrategy,
        onBatchPage: (page) => {
          if (typeof page.batch_id === "string" && typeof page.total_count === "number") {
            setNonBatchScenesActive(false);
            displayedBatchRef.current = page.batch_id;
            setBatchTotalCount(page.total_count);
            setBatchDelivery(deliveryFromPage(page as BatchPageResult));
          }
        },
      }),
    []
  );

  useEffect(() => {
    void loadTransferEnginePrefsFromDesktop().catch(() => {});
    if (isTauriDesktopHost()) {
      void prewarmAccountsMonitoringOnStartup().catch(() => {});
    }
    const lastObservedDirRef = { current: readLastDownloadDir() };
    const syncOpenDraftsIfUnedited = (prevLastDir: string, freshLastDir: string) => {
      if (freshLastDir === prevLastDir) return;
      const fallbackDefault =
        nonTemporaryOutputDir(sarDownloadPolicyRef.current?.default_output_root) ||
        nonTemporaryOutputDir(storageRootPathRef.current);
      const nextResolved = freshLastDir || fallbackDefault;
      const matchesUntouchedPrefill = (currentDir: string) =>
        !currentDir ||
        currentDir === prevLastDir ||
        (Boolean(freshLastDir) && Boolean(fallbackDefault) && currentDir === fallbackDefault);
      setNisarMultiLevelModalSession((current) =>
        current && matchesUntouchedPrefill(current.outputRoot)
          ? { ...current, outputRoot: nextResolved }
          : current,
      );
      setOpticalAoiClipSession((current) =>
        current && matchesUntouchedPrefill(current.outputRoot)
          ? { ...current, outputRoot: nextResolved }
          : current,
      );
      setDownloadConfirmationDraft((current) =>
        current && matchesUntouchedPrefill(current.destinationPrefill)
          ? { ...current, destinationPrefill: nextResolved }
          : current,
      );
      setLandsatDownloadRequest((current) =>
        current && matchesUntouchedPrefill(current.outputRoot)
          ? { ...current, outputRoot: nextResolved }
          : current,
      );
    };
    const unsubscribeLastDir = subscribeLastDownloadDirChange((freshLastDir) => {
      const prev = lastObservedDirRef.current;
      lastObservedDirRef.current = freshLastDir;
      syncOpenDraftsIfUnedited(prev, freshLastDir);
    });
    void hydrateLastDownloadDirFromDesktop()
      .then((freshLastDir) => {
        const prev = lastObservedDirRef.current;
        lastObservedDirRef.current = freshLastDir;
        syncOpenDraftsIfUnedited(prev, freshLastDir);
      })
      .catch(() => {});
    const cleanupStartup = startupEffect();
    return () => {
      unsubscribeLastDir();
      cleanupStartup?.();
    };
  }, [startupEffect]);

  // 任务轮询心跳 (保证下载中心与顶栏 Badge 实时更新)
  useEffect(() => {
    let mounted = true;
    const fetchStatus = async () => {
      try {
        const res = await getDownloadStatus();
        if (!mounted || !res) return;

        const taskList: DownloadTaskItem[] = [];
        if (res.asf_tasks && Array.isArray(res.asf_tasks)) {
          for (const t of res.asf_tasks) {
            const isPaused = Boolean(t.paused || t.task_paused);
            const isFailed = Boolean(t.state === "failed" || t.has_failures);
            const isCompleted = t.state === "completed" || t.done === t.total;
            const status = isPaused ? "paused" : isFailed ? "failed" : isCompleted ? "completed" : "running";

            taskList.push({
              id: t.task_id || "task-unknown",
              name: t.name || (t.snapshot_scenes ? translate("mapWorkbench.desktop.sceneBatch", { scenes: t.snapshot_scenes.length }) : translate("mapWorkbench.desktop.dataDownloadTask")),
              provider: (t as any).provider || translate("mapWorkbench.desktop.unknownSource"),
              dataset: (t as any).dataset || (t as any).product_type || translate("mapWorkbench.desktop.unknownSource"),
              status,
              doneBytes: t.done_bytes || 0,
              totalBytes: typeof t.total_bytes === "number" && t.total_bytes > 0 ? t.total_bytes : null,
              speed: t.bytes_per_second ? `${(t.bytes_per_second / 1024 / 1024).toFixed(1)} MB/s` : "—",
              outputDir: t.output_dir,
              error: t.error,
            });
          }
        }
        setTasks(taskList);
      } catch (e) {
        // 忽略轮询非关键报错
      }
    };

    void fetchStatus();
    // 任务总览轮询统一收敛至 taskOverviewSource
    return () => {
      mounted = false;
    };
  }, []);

  const applyResourceSwitchFilters = useCallback(
    (oldResourceId: string, newResourceId: string) => {
      beginResultTransition();
      activeResourceIdRef.current = newResourceId;
      const oldProfile = sarFilterProfile(oldResourceId);
      const newProfile = sarFilterProfile(newResourceId);
      const cleaned = cleanStaleFilterValues(oldProfile, newProfile, {
        platforms,
        productType,
        polarizations,
        beamModes,
        lookDirection,
        orbitDirection: orbitDirection === "all" ? null : orbitDirection,
        relativeOrbit,
        path,
        frame,
      });
      setPlatforms(cleaned.platforms ?? []);
      if (newProfile?.productTypes && newProfile.productTypes.length > 0) {
        if (cleaned.productType) {
          setProductType(cleaned.productType);
        } else if (newResourceId === "science.sentinel-1.standard.v1") {
          setProductType("SLC");
        } else {
          setProductType("");
        }
      } else {
        setProductType("");
      }
      setPolarizations(cleaned.polarizations ?? []);
      setBeamModes(cleaned.beamModes ?? []);
      setLookDirection(cleaned.lookDirection ?? null);
      setOrbitDirection((cleaned.orbitDirection as any) ?? "all");
      setRelativeOrbit(cleaned.relativeOrbit ? String(cleaned.relativeOrbit) : "");
      setPath(cleaned.path ? String(cleaned.path) : "");
      setFrame(cleaned.frame ? String(cleaned.frame) : "");

      unifiedMapLayerStore.clearUnpinnedLayers("manual");
      setActiveResourceId(newResourceId);
      setSensor(newResourceId);
      if (!newResourceId.startsWith("dem.")) {
        lastImageResourceIdRef.current = newResourceId;
      }
    },
    [
      platforms,
      productType,
      polarizations,
      orbitDirection,
      relativeOrbit,
      path,
      frame,
      beamModes,
      lookDirection,
      beginResultTransition,
    ]
  );

  // 规则 1：切换数据源只切视图，绝不清空其它源结果（包含 NISAR L ↔ S 互切）
  const handleSelectSource = useCallback(
    async (rawResourceId: string) => {
      try {
        if (displayedBatchRef.current && activeResourceIdRef.current !== rawResourceId) {
          setResultBatchCheckedIds(
            workbenchBatchViewKey(displayedBatchRef.current),
            Array.from(checkedSceneIdsRef.current),
          );
        }
        let newResourceId = rawResourceId;
        let companionNotice: TaskOutcomeNotice | null = null;
        if (rawResourceId === "atmospheric.gacos.ztd.v1") {
          unifiedMapLayerStore.clearUnpinnedLayers("manual");
          newResourceId = "atmospheric.gacos.ztd.v1";
          companionNotice = {
            tone: "neutral",
            text: translate("mapWorkbench.desktop.switchedToGacosNotice"),
          };
          if (activeResourceId === newResourceId) {
            setScientificMode("sar");
            setTaskOutcomeNotice(companionNotice);
            return;
          }
        } else if (
          rawResourceId === "orbit.sentinel1.poeorb.v1" ||
          rawResourceId === "orbit.sentinel-1.poeorb.v1"
        ) {
          unifiedMapLayerStore.clearUnpinnedLayers("manual");
          newResourceId = "orbit.sentinel-1.poeorb.v1";
          companionNotice = {
            tone: "neutral",
            text: translate("mapWorkbench.desktop.switchedToPoerbNotice"),
          };
          if (activeResourceId === newResourceId) {
            setScientificMode("sar");
            setTaskOutcomeNotice(companionNotice);
            return;
          }
        } else if (DEM_RESOURCE_ID_TO_CODE[rawResourceId]) {
          const mappedDem = DEM_RESOURCE_ID_TO_CODE[rawResourceId];
          if (!activeResourceIdRef.current.startsWith("dem.")) {
            lastImageResourceIdRef.current = activeResourceIdRef.current;
          }
          unifiedMapLayerStore.clearUnpinnedLayers("manual");
          beginResultTransition();
          setSourceViewLoading(false);
          setBatchTotalCount(null);
          activeResourceIdRef.current = rawResourceId;
          setActiveResourceId(rawResourceId);
          setScientificMode("dem");
          setDemSource(mappedDem);
          setAutoConvertEllipsoid(
            !rawResourceId.includes("ellipsoidal") && rawResourceId !== "dem.nisar-dem.v1",
          );
          setTaskOutcomeNotice({
            tone: "neutral",
            text: translate("mapWorkbench.desktop.switchedToDemMode", {
              source: localizedSourceDisplayName(rawResourceId, locale),
            }),
          });
          return;
        } else if (rawResourceId.startsWith("science.gee.")) {
          if (rawResourceId === "science.gee.catalog.v1") {
            const curOpts = getWorkbenchToolOptions();
            if (!curOpts.geeAssetId) {
              updateWorkbenchToolOptions({
                geeAssetId: "ALL",
                geeTheme: "all",
                geeSelectedPresetId: "science.gee.catalog.v1",
              });
            }
          } else {
            const presetGeeAsset = CATALOG_METADATA_REGISTRY[rawResourceId]?.geeAssetId;
            updateWorkbenchToolOptions({
              ...(presetGeeAsset ? { geeAssetId: presetGeeAsset } : {}),
              geeSelectedPresetId: rawResourceId,
            });
          }
          newResourceId = "science.gee.catalog.v1";
          const afterOpts = getWorkbenchToolOptions();
          const hasSpecificGeeAsset = Boolean(afterOpts.geeAssetId && afterOpts.geeAssetId !== "ALL");
          if (scientificMode === "gee") {
            unifiedMapLayerStore.clearUnpinnedLayers("manual");
            if (activeResourceIdRef.current !== newResourceId) {
              activeResourceIdRef.current = newResourceId;
              setActiveResourceId(newResourceId);
            }
            setScientificMode("gee");
            setTaskOutcomeNotice({
              tone: "neutral",
              text: hasSpecificGeeAsset
                ? translate("mapWorkbench.desktop.switchedGeeAssetNotice", { asset: afterOpts.geeAssetId })
                : translate("mapWorkbench.desktop.stayedInGeeNotice"),
            });
            return;
          }
          if (hasSpecificGeeAsset) {
            companionNotice = {
              tone: "neutral",
              text: translate("mapWorkbench.desktop.selectedGeeAssetNotice", { asset: afterOpts.geeAssetId }),
            };
          }
        }
        if (isNisarLogicalResourceId(newResourceId) && !isNisarLogicalResourceId(activeResourceId)) {
          updateWorkbenchToolOptions({ nisarProductLevel: "RSLC" });
        }
        setScientificMode("sar");
        if (
          (newResourceId === "science.sentinel-2.l2a.v1" || newResourceId === "science.landsat.c2-l2.v1")
          && ["cdse", "gee"].includes(getActiveDatasetProvider(newResourceId))
        ) {
          setActiveDatasetProvider(newResourceId, "mpc");
        } else if (
          newResourceId === "science.sentinel-2.l1c.v1"
          && getActiveDatasetProvider(newResourceId) === "gee"
        ) {
          setActiveDatasetProvider(newResourceId, "earth-search");
        }
        silentFallbackAttemptsRef.current.delete(newResourceId);
        if (activeResourceId !== newResourceId) {
          updateWorkbenchToolOptions({
            openGeodataSubProduct: "",
            derivedSarTrack: "",
            derivedSarFrame: "",
            usgsMinMagnitude: "4.5",
            usgsMaxMagnitude: "",
            usgsMaxDepthKm: "",
            bhoonidhiEos04Orbit: "ALL",
            bhoonidhiEos04Polarization: "ALL",
            bhoonidhiEos04LookDirection: "ALL",
            mpcS1RtcPlatform: "ALL",
            gemSlipType: "ALL",
            gemMinSlipRate: "",
            gemFaultQuery: "",
            swotSubtype: "ALL",
            swotCycle: "",
            swotPass: "",
            swotContinent: "ALL",
          });
        }
        const dateResolution = resolveDateWindowOnResourceSwitch({
          prevResourceId: activeResourceId,
          nextResourceId: newResourceId,
          current: { start: startDateRef.current, end: endDateRef.current },
          savedPreHistorical: preHistoricalDateRangeRef.current,
          fallbackModern: defaultRecentDateRange(),
        });
        preHistoricalDateRangeRef.current = dateResolution.nextSavedPreHistorical;
        if (dateResolution.changed) {
          startDateRef.current = dateResolution.next.start;
          endDateRef.current = dateResolution.next.end;
          setStartDate(dateResolution.next.start);
          setEndDate(dateResolution.next.end);
        }
        applyResourceSwitchFilters(activeResourceId, newResourceId);
        if (companionNotice) {
          setTaskOutcomeNotice(companionNotice);
        }
        const requestGeneration = sourceSwitchGenerationRef.current;

        const optSchema = SEARCH_FILTER_SCHEMA_CATALOG.schemas.find(
          (s) => s.resource_id === newResourceId
        );
        if (optSchema) {
          setOpticalDrafts((prev) => {
            if (prev[newResourceId]) return prev;
            return {
              ...prev,
              [newResourceId]: initialSearchFilterDraft(optSchema),
            };
          });
        }

        const view = batchFor(newResourceId);
        if (view?.batch_id) {
          try {
            const safeViewRevision =
              typeof view.revision === "number" ? view.revision : 0;
            const page = await getBatchPage(view.batch_id, safeViewRevision);
            if (requestGeneration !== sourceSwitchGenerationRef.current || activeResourceIdRef.current !== newResourceId) return;
            const latestView = batchFor(newResourceId);
            if (!latestView || latestView.batch_id !== view.batch_id || latestView.revision !== safeViewRevision) {
              setSourceViewLoading(false);
              setSourceViewError(translate("mapWorkbench.desktop.sourceViewLoadFailed"));
              return;
            }
            applyFirstBatchPage(page);
            setSourceViewLoading(false);
            setSelectedSceneId(null);
            // Restore persisted checked scene IDs for this batch from the shared SSOT store.
            const savedChecked =
              peekResultBatchViewState(workbenchBatchViewKey(page.batch_id))?.checkedSceneIds ?? [];
            const validIds = new Set(page.scenes.map((s) => s.scene_id));
            const restoredIds = savedChecked.filter((id) => validIds.has(id));
            checkedScenesRef.current.clear();
            for (const sc of page.scenes) {
              if (restoredIds.includes(sc.scene_id)) {
                checkedScenesRef.current.set(sc.scene_id, sc);
              }
            }
            setCheckedSceneIds(new Set(restoredIds));
            setAllMatchingSelected(false);
            setExcludedSceneIds(new Set());
            // Keep multi-source active capsule aligned when switching via left-panel selector.
            if (workbenchMultiBatchesRef.current.length >= 2) {
              const matchedIdx = findMatchingMultiSourceBatchIndex(
                workbenchMultiBatchesRef.current,
                page.batch_id,
                newResourceId,
                activeWorkbenchMultiBatchIdRef.current,
              );
              const matched = matchedIdx >= 0 ? workbenchMultiBatchesRef.current[matchedIdx] : null;
              const nextActiveId = matched ? matched.batchId : null;
              activeWorkbenchMultiBatchIdRef.current = nextActiveId;
              setActiveWorkbenchMultiBatchId(nextActiveId);
            }
          } catch (err) {
            console.warn("Load batch page error:", err);
            if (requestGeneration === sourceSwitchGenerationRef.current && activeResourceIdRef.current === newResourceId) {
              setSourceViewLoading(false);
              setSourceViewError(translate("mapWorkbench.desktop.sourceViewLoadFailed"));
            }
          }
        } else {
          // 当前源尚无批次：只显示该源的空状态，绝不影响其他源的独立视图；取消旧胶囊假激活高亮
          if (workbenchMultiBatchesRef.current.length >= 2) {
            activeWorkbenchMultiBatchIdRef.current = null;
            setActiveWorkbenchMultiBatchId(null);
          }
          setScenes([]);
          setSourceViewLoading(false);
          setBatchTotalCount(null);
          setBatchDelivery(null);
          loadMoreGenerationRef.current += 1;
          loadMoreInFlightRef.current = false;
          setLoadingMore(false);
          setLoadMoreError(null);
          setRowStates(new Map());
          setSelectedSceneId(null);
          checkedScenesRef.current.clear();
          setCheckedSceneIds(new Set());
          setAllMatchingSelected(false);
          setExcludedSceneIds(new Set());
        }
      } catch (err) {
        console.warn("Select source error:", err);
        setSourceViewLoading(false);
      }
    },
    [activeResourceId, scientificMode, productType, applyResourceSwitchFilters, sourceViews, applyFirstBatchPage, batchFor, beginResultTransition, locale, translate]
  );

  // Source views can arrive after the user switches away from the startup
  // source. Load that selected source once its batch becomes known.
  useEffect(() => {
    if (sourceSwitchGenerationRef.current === 0 || displayedBatchRef.current !== null
      || nonBatchScenesActiveRef.current || searchingRef.current || activeSearchIdRef.current
      || sourceViewLoading || sourceViewError) return;
    if (!sourceViews.some((view) => view.resource_id === activeResourceId && view.batch_id)) return;
    void handleSelectSource(activeResourceId).catch(() => {});
  }, [sourceViews, activeResourceId, sourceViewLoading, sourceViewError, handleSelectSource]);

  const hydrateAgentSessionBatch = useCallback(
    async (
      sessionId: string,
      batchId: string,
      revision: number,
      resourceId: string | null,
      overrideTotalCount?: number | null,
      selectThisBatch?: boolean
    ) => {
      const clearGeneration = agentSessionClearGenerationsRef.current.current(sessionId);
      const isCurrent = () =>
        agentSessionClearGenerationsRef.current.current(sessionId) === clearGeneration;
      try {
        await hydrateAgentSessionBatchIfCurrent({
          sessionId,
          batchId,
          revision,
          resourceId,
          overrideTotalCount,
          selectThisBatch,
          isCurrent,
          isActiveSession: () => activeAgentSessionIdRef.current === sessionId,
          getBatchPage,
          upsertBatch: upsertAgentSessionBatch,
          onActiveSessionHydrated: (saved) => {
            setAgentSessionWorkspace(saved);
          },
        });
      } catch (err) {
        console.warn("Hydrate agent session batch error:", err);
      }
    },
    []
  );

  const handleSendScenesToInsar = useCallback(
    (
      nextScenes: readonly SceneRow[],
      options?: {
        allMatching?: boolean;
        defaultName?: string | null;
        tab?: "compose" | "inversion";
      },
    ) => {
      const deduped: SceneRow[] = [];
      const seen = new Set<string>();
      for (const scene of nextScenes) {
        if (!seen.has(scene.scene_id)) {
          seen.add(scene.scene_id);
          deduped.push(scene);
        }
      }
      setInsarStagedScenes(deduped);
      setInsarStagedAllMatching(Boolean(options?.allMatching));
      setInsarStagedDefaultName(options?.defaultName ?? aoiLabel ?? null);
      setInsarFocusTabRequest({
        tab: options?.tab ?? "compose",
        nonce: Date.now(),
      });
      setDownloadDrawerOpen(false);
      navigate("insar");
    },
    [aoiLabel, navigate],
  );

  const handleOpenInsarFromWorkbench = useCallback(() => {
    handleSendScenesToInsar(checkedScenes, {
      allMatching: allMatchingSelected,
      defaultName: aoiLabel,
    });
  }, [allMatchingSelected, aoiLabel, checkedScenes, handleSendScenesToInsar]);

  const handleGoToWorkbenchFromInsar = useCallback(
    (suggestedSource?: "burst" | "slc") => {
      setDownloadDrawerOpen(false);
      navigate("workbench");
      if (suggestedSource === "burst") {
        void handleSelectSource("science.sentinel-1.slc-burst.v1").catch(() => {});
      } else if (suggestedSource === "slc") {
        void handleSelectSource("science.sentinel-1.standard.v1").catch(() => {});
      }
    },
    [handleSelectSource, navigate],
  );

  const queryInsarMapPixel = useCallback(
    async (
      layer: InsarMapOverlayLayer,
      lat: number,
      lon: number,
      fitOverride?: "linear" | "linear_seasonal",
      compareRefOverride?: string | null,
    ) => {
      const caps = getInsarOverlayCapabilities(layer);
      if (!caps.supportsPixelQuery) {
        return null;
      }
      const token = insarMapGenTrackerRef.current.beginPixelQuery();
      setInsarMapQueryingPixel(true);
      setInsarMapInspectError(null);
      if (caps.isHyp3Dinsar) {
        try {
          const px = await insarDinsarQueryPixel({
            workspace_dir: layer.dinsarWorkspaceDir || layer.workspaceDir,
            lat,
            lon,
            min_coherence: layer.dinsarMinCoherence ?? layer.minSpatialCoh ?? 0.25,
            apply_water_mask: layer.dinsarApplyWaterMask ?? true,
          });
          if (!insarMapGenTrackerRef.current.isPixelQueryCurrent(token)) return null;
          setInsarMapPixelData(null);
          setInsarMapDinsarPixelData(px);
          return px;
        } catch (err) {
          if (!insarMapGenTrackerRef.current.isPixelQueryCurrent(token)) return null;
          setInsarMapInspectError(extractHyp3ErrorMessage(err));
          return null;
        } finally {
          if (insarMapGenTrackerRef.current.isPixelQueryCurrent(token)) {
            setInsarMapQueryingPixel(false);
          }
        }
      }
      const effectiveRef =
        compareRefOverride !== undefined ? compareRefOverride : insarMapCompareRefLalo;
      try {
        const px = (await insarMintpyQueryPixel({
          workspace_dir: layer.workspaceDir,
          conda_env_path: layer.condaEnvPath,
          lat,
          lon,
          fit_model: fitOverride ?? insarMapFitModel,
          compare_reference_lalo: effectiveRef,
        })) as unknown as MintpyPixelData;
        if (!insarMapGenTrackerRef.current.isPixelQueryCurrent(token)) return null;
        setInsarMapDinsarPixelData(null);
        setInsarMapPixelData(px);
        return px;
      } catch (err) {
        if (!insarMapGenTrackerRef.current.isPixelQueryCurrent(token)) return null;
        setInsarMapInspectError(extractHyp3ErrorMessage(err));
        return null;
      } finally {
        if (insarMapGenTrackerRef.current.isPixelQueryCurrent(token)) {
          setInsarMapQueryingPixel(false);
        }
      }
    },
    [insarMapCompareRefLalo, insarMapFitModel],
  );

  const handlePreviewInsarExportOnMap = useCallback(
    async (filePath: string) => {
      const trimmed = filePath.trim();
      if (!trimmed) return;
      try {
        const inspected = await inspectLocalGisFile(trimmed, { renderPreview: true });
        const pushed = pushLocalGisResultToMapLayer(inspected, "manual");
        if (!pushed.ok) {
          emitTopToast({
            tone: "danger",
            text: pushed.error,
          });
          return;
        }
        if (pushed.layer.bbox) {
          const [west, south, east, north] = pushed.layer.bbox;
          if ([west, south, east, north].every((v) => Number.isFinite(v))) {
            setInsarMapFocusRequest((prev) => ({
              bbox: { west, south, east, north, crs: "EPSG:4326" },
              nonce: (prev?.nonce ?? 0) + 1,
            }));
          }
        }
        setDownloadDrawerOpen(false);
        navigate("workbench");
        emitTopToast({
          tone: "success",
          text: translate("panels.hyp3.pushToMapDoneToast", { name: pushed.layer.title }),
        });
      } catch (err) {
        console.warn("[insar] preview exported output on map failed:", err);
        emitTopToast({
          tone: "danger",
          text: extractHyp3ErrorMessage(err),
        });
      }
    },
    [navigate, translate],
  );

  const handlePushInsarToMap = useCallback(
    (layer: InsarMapOverlayLayer) => {
      const caps = getInsarOverlayCapabilities(layer);
      insarMapGenTrackerRef.current.resetOverlay();
      insarMapDisplayGenRef.current += 1;
      cancelInsarMapDisplayDebounce();
      const prevActiveId = insarMapOverlayActiveIdRef.current;
      const wasRegistered = insarMapOverlayRegisteredRef.current;
      if (wasRegistered && prevActiveId && prevActiveId !== layer.id) {
        unifiedMapLayerStore.removeLayer("manual", prevActiveId);
      }
      insarMapOverlayActiveIdRef.current = layer.id;
      insarMapOverlayRegisteredRef.current = true;
      requestedMapDisplayRef.current = {
        colormap: caps.isHyp3Dinsar
          ? layer.colormap || "vik"
          : normalizeVelocityColormap(layer.colormap),
        minSpatialCoh: layer.dinsarMinCoherence ?? layer.minSpatialCoh ?? (caps.isHyp3Dinsar ? 0.25 : 0.4),
        maxVelocityStdMmYr: layer.maxVelocityStdMmYr ?? 0.0,
        vabsOverrideMmYr: layer.vabsOverrideMmYr ?? null,
        stretchMode: layer.stretchMode ?? (layer.vabsOverrideMmYr != null ? "symmetric" : "auto"),
        vminOverrideMmYr: layer.vminMmYr ?? null,
        vmaxOverrideMmYr: layer.vmaxMmYr ?? null,
      };
      setInsarMapOverlay(layer);
      upsertInsarOverlayInUnifiedStore("manual", {
        id: layer.id,
        title: layer.title,
        subtitle: layer.provenance.engine
          ? `${layer.provenance.engine} · ${layer.unit || "mm/yr"}`
          : layer.unit || "mm/yr",
        insarProjectId: layer.stackId || layer.workspaceDir || layer.id,
        productKind: caps.isSinglePair
          ? (layer.layerKind ?? "los_displacement")
          : "los_velocity",
        workspaceDir: layer.workspaceDir,
        boundsWgs84: [
          layer.boundsWgs84.west,
          layer.boundsWgs84.south,
          layer.boundsWgs84.east,
          layer.boundsWgs84.north,
        ],
        unit: layer.unit || (caps.isSinglePair ? "mm" : "mm/yr"),
        visible: layer.visible,
        opacity: layer.opacity,
        sourceKind: layer.provenance.sourceKind,
        referenceLat: layer.referenceLat,
        referenceLon: layer.referenceLon,
        operation: caps.isHyp3Dinsar
          ? "hyp3_dinsar"
          : caps.isLocalBurstDinsar
            ? "local_burst_dinsar"
            : layer.provenance.sourceKind,
        colormap: caps.isHyp3Dinsar
          ? layer.colormap || "vik"
          : normalizeVelocityColormap(layer.colormap),
        stretchMode: layer.stretchMode,
        vabsOverrideMmYr: layer.vabsOverrideMmYr,
        p98AbsMmYr: layer.p98AbsMmYr,
        vminMmYr: layer.vminMmYr,
        vmaxMmYr: layer.vmaxMmYr,
        previewDataUrl: layer.pngDataUrl,
        managedByInsarMapBinding: true,
      });
      setInsarMapInspectMode(caps.supportsPixelQuery ? "query" : "off");
      if (caps.supportsPixelQuery) {
        cfGridInspection.setPickingTransectEndpoint(null);
        cfGridInspection.setInspectActive(false);
      }
      setInsarMapPixelData(null);
      setInsarMapDinsarPixelData(null);
      setInsarMapInspectError(null);
      setInsarMapCompareRefLalo(null);
      setInsarMapQueryingPixel(false);
      setInsarMapApplyingRef(false);
      setInsarMapFocusRequest((prev) => ({
        bbox: layer.boundsWgs84,
        nonce: (prev?.nonce ?? 0) + 1,
      }));
      setInsarMapStageNonce((n) => n + 1);
      setDownloadDrawerOpen(false);
      navigate("workbench");
      emitTopToast({
        tone: "success",
        text: translate(
          caps.isSinglePair
            ? "panels.hyp3.pushToMapDoneToastLocal"
            : "panels.hyp3.pushToMapDoneToast",
          { name: layer.title },
        ),
      });
    },
    [navigate, translate],
  );

  const handleInsarMapApplyFullRef = useCallback(
    async (lat: number, lon: number) => {
      if (!insarMapOverlay) return;
      const caps = getInsarOverlayCapabilities(insarMapOverlay);
      if (!caps.supportsRefRepick) {
        return;
      }
      const refToken = insarMapGenTrackerRef.current.beginRefApply();
      const snapshotLayer = insarMapOverlay;
      const refStr = `${lat.toFixed(6)},${lon.toFixed(6)}`;
      setInsarMapApplyingRef(true);
      setInsarMapInspectError(null);
      try {
        if (caps.isHyp3Dinsar) {
          const activeKind: Hyp3DinsarLayerKind =
            snapshotLayer.dinsarActiveLayerKind === "wrapped_phase" ||
            snapshotLayer.dinsarActiveLayerKind === "coherence"
              ? snapshotLayer.dinsarActiveLayerKind
              : snapshotLayer.layerKind === "wrapped_phase" ||
                  snapshotLayer.layerKind === "coherence"
                ? snapshotLayer.layerKind
                : "los_displacement";
          const res = await insarDinsarRenderOverlay({
            workspace_dir: snapshotLayer.dinsarWorkspaceDir || snapshotLayer.workspaceDir,
            layer_kind: activeKind,
            colormap: snapshotLayer.colormap ?? undefined,
            min_coherence: snapshotLayer.dinsarMinCoherence ?? snapshotLayer.minSpatialCoh ?? 0.25,
            apply_water_mask: snapshotLayer.dinsarApplyWaterMask ?? true,
            fringe_scale: snapshotLayer.fringeScale ?? 1.0,
            stretch_vabs_mm: snapshotLayer.vabsOverrideMmYr ?? null,
            ref_lat: lat,
            ref_lon: lon,
          });
          if (!insarMapGenTrackerRef.current.isRefApplyCurrent(refToken)) return;
          const rebuilt = buildHyp3DinsarOverlayLayer(res);
          const mergedRefOverlay: InsarMapOverlayLayer = {
            ...rebuilt,
            id: snapshotLayer.id,
            visible: snapshotLayer.visible,
            opacity: snapshotLayer.opacity,
            vabsOverrideMmYr: snapshotLayer.vabsOverrideMmYr ?? null,
            stretchMode: snapshotLayer.stretchMode ?? "auto",
          };
          setInsarMapOverlay((prev) =>
            prev && prev.id === snapshotLayer.id
              ? { ...mergedRefOverlay, visible: prev.visible, opacity: prev.opacity }
              : prev,
          );
          if (insarMapOverlayActiveIdRef.current === snapshotLayer.id) {
            upsertInsarOverlayInUnifiedStore("manual", {
              id: mergedRefOverlay.id,
              title: mergedRefOverlay.title,
              subtitle: `${mergedRefOverlay.provenance.engine} · ${mergedRefOverlay.unit || "mm"}`,
              insarProjectId: mergedRefOverlay.stackId || mergedRefOverlay.workspaceDir || mergedRefOverlay.id,
              productKind: mergedRefOverlay.layerKind ?? "los_displacement",
              workspaceDir: mergedRefOverlay.workspaceDir,
              boundsWgs84: [
                mergedRefOverlay.boundsWgs84.west,
                mergedRefOverlay.boundsWgs84.south,
                mergedRefOverlay.boundsWgs84.east,
                mergedRefOverlay.boundsWgs84.north,
              ],
              unit: mergedRefOverlay.unit || "mm",
              visible: mergedRefOverlay.visible,
              opacity: mergedRefOverlay.opacity,
              sourceKind: mergedRefOverlay.provenance.sourceKind,
              referenceLat: mergedRefOverlay.referenceLat,
              referenceLon: mergedRefOverlay.referenceLon,
              operation: "hyp3_dinsar",
              colormap: mergedRefOverlay.colormap || "vik",
              stretchMode: mergedRefOverlay.stretchMode,
              vabsOverrideMmYr: mergedRefOverlay.vabsOverrideMmYr,
              p98AbsMmYr: mergedRefOverlay.p98AbsMmYr,
              previewDataUrl: mergedRefOverlay.pngDataUrl,
              managedByInsarMapBinding: true,
            });
          }
          if (!cfGridTakesMapClicksRef.current) {
            setInsarMapInspectMode("query");
          }
          await queryInsarMapPixel(mergedRefOverlay, lat, lon);
          return;
        }
        await insarMintpyApplyCorrections({
          workspace_dir: snapshotLayer.workspaceDir,
          conda_env_path: snapshotLayer.condaEnvPath,
          reference_lalo: refStr,
          deramp: snapshotLayer.provenance.deramp || "linear",
          troposphere: snapshotLayer.provenance.troposphere || "no",
          topographic_residual:
            snapshotLayer.provenance.topographicResidual !== "false",
        });
        if (!insarMapGenTrackerRef.current.isRefApplyCurrent(refToken)) return;
        // Codex R3-1: always rebuild post-correction raster using the latest requested display
        // options and a fresh display generation so concurrent colormap/filter clicks never
        // leave pre-correction velocities rendered.
        const latestOpts = requestedMapDisplayRef.current ?? {
          colormap: normalizeVelocityColormap(snapshotLayer.colormap),
          minSpatialCoh: snapshotLayer.minSpatialCoh ?? 0.4,
          maxVelocityStdMmYr: snapshotLayer.maxVelocityStdMmYr ?? 0.0,
          vabsOverrideMmYr: snapshotLayer.vabsOverrideMmYr ?? null,
          stretchMode: snapshotLayer.stretchMode ?? (snapshotLayer.vabsOverrideMmYr != null ? "symmetric" : "auto"),
          vminOverrideMmYr: snapshotLayer.vminMmYr ?? null,
          vmaxOverrideMmYr: snapshotLayer.vmaxMmYr ?? null,
        };
        const postGen = ++insarMapDisplayGenRef.current;
        const ov = (await insarMintpyQueryResult({
          workspace_dir: snapshotLayer.workspaceDir,
          conda_env_path: snapshotLayer.condaEnvPath,
          colormap: latestOpts.colormap,
          min_spatial_coh: latestOpts.minSpatialCoh,
          max_velocity_std_mm_yr: latestOpts.maxVelocityStdMmYr,
          vabs_override_mm_yr: latestOpts.vabsOverrideMmYr,
          stretch_mode: latestOpts.stretchMode,
          vmin_override_mm_yr: latestOpts.stretchMode === "asymmetric" ? latestOpts.vminOverrideMmYr : null,
          vmax_override_mm_yr: latestOpts.stretchMode === "asymmetric" ? latestOpts.vmaxOverrideMmYr : null,
        })) as MintpyOverviewData;
        if (
          !insarMapGenTrackerRef.current.isRefApplyCurrent(refToken) ||
          insarMapDisplayGenRef.current !== postGen
        ) {
          return;
        }
        const rebuilt = buildInsarMapOverlayFromResult({
          overview: ov,
          workspaceDir: snapshotLayer.workspaceDir,
          condaEnvPath: snapshotLayer.condaEnvPath,
          stackId: snapshotLayer.stackId,
          stackName: snapshotLayer.title,
          sourceKind: snapshotLayer.provenance.sourceKind,
          deramp: snapshotLayer.provenance.deramp,
          troposphere: snapshotLayer.provenance.troposphere,
          topographicResidual:
            snapshotLayer.provenance.topographicResidual !== "false",
        });
        if (rebuilt) {
          const mergedRefOverlay: InsarMapOverlayLayer = {
            ...rebuilt,
            id: snapshotLayer.id,
            visible: snapshotLayer.visible,
            opacity: snapshotLayer.opacity,
            deformationTifPath: snapshotLayer.deformationTifPath ?? rebuilt.deformationTifPath ?? null,
            coherenceTifPath: snapshotLayer.coherenceTifPath ?? rebuilt.coherenceTifPath ?? null,
            provenance: snapshotLayer.provenance,
          };
          setInsarMapOverlay((prev) =>
            prev && prev.id === snapshotLayer.id
              ? {
                  ...rebuilt,
                  id: prev.id,
                  visible: prev.visible,
                  opacity: prev.opacity,
                  deformationTifPath: prev.deformationTifPath ?? rebuilt.deformationTifPath ?? null,
                  coherenceTifPath: prev.coherenceTifPath ?? rebuilt.coherenceTifPath ?? null,
                  provenance: prev.provenance,
                }
              : prev,
          );
          if (insarMapOverlayActiveIdRef.current === snapshotLayer.id) {
            syncInsarOverlayToUnifiedStore("manual", {
              ...mergedRefOverlay,
              previewDataUrl: mergedRefOverlay.pngDataUrl,
              colormap: normalizeVelocityColormap(mergedRefOverlay.colormap),
              referenceLat: mergedRefOverlay.referenceLat,
              referenceLon: mergedRefOverlay.referenceLon,
            });
          }
        }
        setInsarMapCompareRefLalo(null);
        await queryInsarMapPixel(
          rebuilt ?? snapshotLayer,
          lat,
          lon,
          insarMapFitModel,
          null,
        );
      } catch (err) {
        if (insarMapGenTrackerRef.current.isRefApplyCurrent(refToken)) {
          setInsarMapInspectError(extractHyp3ErrorMessage(err));
        }
      } finally {
        if (insarMapGenTrackerRef.current.isRefApplyCurrent(refToken)) {
          setInsarMapApplyingRef(false);
        }
      }
    },
    [insarMapFitModel, insarMapOverlay, queryInsarMapPixel],
  );

  const handleInsarMapInspectClick = useCallback(
    async (wgsLat: number, wgsLon: number) => {
      if (!insarMapOverlay) return;
      const caps = getInsarOverlayCapabilities(insarMapOverlay);
      if (!caps.supportsPixelQuery) {
        return;
      }
      if (caps.isHyp3Dinsar) {
        if (insarMapInspectMode === "pick_reference") {
          await handleInsarMapApplyFullRef(wgsLat, wgsLon);
          return;
        }
        await queryInsarMapPixel(insarMapOverlay, wgsLat, wgsLon);
        return;
      }
      if (insarMapInspectMode === "pick_reference") {
        const candRef = `${wgsLat.toFixed(6)},${wgsLon.toFixed(6)}`;
        const px = await queryInsarMapPixel(
          insarMapOverlay,
          wgsLat,
          wgsLon,
          insarMapFitModel,
          candRef,
        );
        if (px && px.status === "ok") {
          setInsarMapCompareRefLalo(candRef);
          if (!cfGridTakesMapClicksRef.current) {
            setInsarMapInspectMode("query");
          }
        }
        return;
      }
      await queryInsarMapPixel(insarMapOverlay, wgsLat, wgsLon);
    },
    [
      handleInsarMapApplyFullRef,
      insarMapFitModel,
      insarMapInspectMode,
      insarMapOverlay,
      queryInsarMapPixel,
    ],
  );

  const handleInsarMapSetCompareRef = useCallback(
    (lat: number, lon: number) => {
      if (!insarMapOverlay) return;
      const caps = getInsarOverlayCapabilities(insarMapOverlay);
      if (!caps.supportsTimeSeriesChart) {
        return;
      }
      const nextRef = `${lat.toFixed(6)},${lon.toFixed(6)}`;
      setInsarMapCompareRefLalo(nextRef);
      void queryInsarMapPixel(insarMapOverlay, lat, lon, insarMapFitModel, nextRef);
    },
    [insarMapFitModel, insarMapOverlay, queryInsarMapPixel],
  );

  const handleInsarMapResetRef = useCallback(() => {
    setInsarMapCompareRefLalo(null);
    if (
      insarMapOverlay &&
      insarMapPixelData?.lat != null &&
      insarMapPixelData?.lon != null
    ) {
      void queryInsarMapPixel(
        insarMapOverlay,
        insarMapPixelData.lat,
        insarMapPixelData.lon,
        insarMapFitModel,
        null,
      );
    }
  }, [insarMapFitModel, insarMapOverlay, insarMapPixelData, queryInsarMapPixel]);

  const handleInsarMapDisplayOptions = useCallback(
    async (patch: {
      colormap?: InsarVelocityColormap;
      minSpatialCoh?: number;
      vabsOverrideMmYr?: number | null;
      stretchMode?: InsarStretchMode;
      vminOverrideMmYr?: number | null;
      vmaxOverrideMmYr?: number | null;
      layerKind?: Hyp3DinsarLayerKind;
      applyWaterMask?: boolean;
      fringeScale?: number;
    }) => {
      if (!insarMapOverlay) return;
      const snapshot = insarMapOverlay;
      const caps = getInsarOverlayCapabilities(snapshot);
      if (!caps.supportsDisplayControls) return;

      if (caps.isHyp3Dinsar) {
        const currentLayerKind: Hyp3DinsarLayerKind =
          snapshot.dinsarActiveLayerKind === "wrapped_phase" ||
          snapshot.dinsarActiveLayerKind === "coherence"
            ? snapshot.dinsarActiveLayerKind
            : snapshot.layerKind === "wrapped_phase" || snapshot.layerKind === "coherence"
              ? snapshot.layerKind
              : "los_displacement";
        const nextLayerKind = patch.layerKind ?? currentLayerKind;
        const layerKindChanged = nextLayerKind !== currentLayerKind;
        const nextColormap =
          patch.colormap !== undefined
            ? patch.colormap
            : layerKindChanged
              ? null
              : (snapshot.colormap ?? null);
        const nextMinCoh =
          patch.minSpatialCoh !== undefined
            ? patch.minSpatialCoh
            : (snapshot.dinsarMinCoherence ?? snapshot.minSpatialCoh ?? 0.25);
        const nextWaterMask =
          patch.applyWaterMask !== undefined
            ? patch.applyWaterMask
            : (snapshot.dinsarApplyWaterMask ?? true);
        const nextFringeScale =
          patch.fringeScale !== undefined
            ? patch.fringeScale
            : (snapshot.fringeScale ?? 1.0);
        const nextStretchVabs =
          patch.vabsOverrideMmYr !== undefined
            ? patch.vabsOverrideMmYr
            : patch.stretchMode === "auto"
              ? null
              : (snapshot.vabsOverrideMmYr ?? null);

        cancelInsarMapDisplayDebounce();
        const gen = ++insarMapDisplayGenRef.current;
        await new Promise<void>((resolve) => {
          const timer = setTimeout(() => {
            insarMapDisplayDebounceRef.current = null;
            resolve();
          }, 150);
          insarMapDisplayDebounceRef.current = {
            timer,
            flushCancel: resolve,
          };
        });
        if (
          insarMapDisplayGenRef.current !== gen ||
          insarMapOverlayActiveIdRef.current !== snapshot.id
        ) {
          return;
        }
        try {
          const res = await insarDinsarRenderOverlay({
            workspace_dir: snapshot.dinsarWorkspaceDir || snapshot.workspaceDir,
            layer_kind: nextLayerKind,
            colormap: nextColormap,
            min_coherence: nextMinCoh,
            apply_water_mask: nextWaterMask,
            fringe_scale: nextFringeScale,
            stretch_vabs_mm: nextStretchVabs,
            ref_lat: snapshot.referenceLat ?? null,
            ref_lon: snapshot.referenceLon ?? null,
          });
          if (
            insarMapDisplayGenRef.current !== gen ||
            insarMapOverlayActiveIdRef.current !== snapshot.id
          ) {
            return;
          }
          const rebuilt = buildHyp3DinsarOverlayLayer(res);
          const mergedOverlay: InsarMapOverlayLayer = {
            ...rebuilt,
            id: snapshot.id,
            visible: snapshot.visible,
            opacity: snapshot.opacity,
            vabsOverrideMmYr: nextStretchVabs,
            stretchMode: nextStretchVabs != null ? "symmetric" : "auto",
          };
          setInsarMapOverlay((prev) =>
            prev && prev.id === snapshot.id
              ? { ...mergedOverlay, visible: prev.visible, opacity: prev.opacity }
              : prev,
          );
          upsertInsarOverlayInUnifiedStore("manual", {
            id: mergedOverlay.id,
            title: mergedOverlay.title,
            subtitle: `${mergedOverlay.provenance.engine} · ${mergedOverlay.unit || "mm"}`,
            insarProjectId: mergedOverlay.stackId || mergedOverlay.workspaceDir || mergedOverlay.id,
            productKind: mergedOverlay.layerKind ?? "los_displacement",
            workspaceDir: mergedOverlay.workspaceDir,
            boundsWgs84: [
              mergedOverlay.boundsWgs84.west,
              mergedOverlay.boundsWgs84.south,
              mergedOverlay.boundsWgs84.east,
              mergedOverlay.boundsWgs84.north,
            ],
            unit: mergedOverlay.unit || "mm",
            visible: mergedOverlay.visible,
            opacity: mergedOverlay.opacity,
            sourceKind: mergedOverlay.provenance.sourceKind,
            referenceLat: mergedOverlay.referenceLat,
            referenceLon: mergedOverlay.referenceLon,
            operation: "hyp3_dinsar",
            colormap: mergedOverlay.colormap || "vik",
            stretchMode: mergedOverlay.stretchMode,
            vabsOverrideMmYr: mergedOverlay.vabsOverrideMmYr,
            p98AbsMmYr: mergedOverlay.p98AbsMmYr,
            previewDataUrl: mergedOverlay.pngDataUrl,
            managedByInsarMapBinding: true,
          });
          const maskOrFringeChanged =
            patch.minSpatialCoh !== undefined ||
            patch.applyWaterMask !== undefined ||
            patch.fringeScale !== undefined;
          const openDinsarPixel = insarMapDinsarPixelRef.current;
          if (
            maskOrFringeChanged &&
            openDinsarPixel?.lat != null &&
            openDinsarPixel?.lon != null
          ) {
            void queryInsarMapPixel(
              mergedOverlay,
              openDinsarPixel.lat,
              openDinsarPixel.lon,
            );
          }
        } catch {
          // Keep previous rendered overlay & legend in lockstep on worker failure.
        }
        return;
      }

      const baseReq = requestedMapDisplayRef.current ?? {
        colormap: normalizeVelocityColormap(snapshot.colormap),
        minSpatialCoh: snapshot.minSpatialCoh ?? 0.4,
        maxVelocityStdMmYr: snapshot.maxVelocityStdMmYr ?? 0.0,
        vabsOverrideMmYr: snapshot.vabsOverrideMmYr ?? null,
        stretchMode: snapshot.stretchMode ?? (snapshot.vabsOverrideMmYr != null ? "symmetric" : "auto"),
        vminOverrideMmYr: snapshot.vminMmYr ?? null,
        vmaxOverrideMmYr: snapshot.vmaxMmYr ?? null,
      };
      const nextColormap = patch.colormap
        ? normalizeVelocityColormap(patch.colormap)
        : baseReq.colormap;
      const nextMinCoh =
        patch.minSpatialCoh !== undefined ? patch.minSpatialCoh : baseReq.minSpatialCoh;
      const nextMaxStd = baseReq.maxVelocityStdMmYr;
      const nextStretchMode: InsarStretchMode =
        patch.stretchMode !== undefined
          ? patch.stretchMode
          : patch.vabsOverrideMmYr !== undefined
            ? patch.vabsOverrideMmYr === null
              ? "auto"
              : "symmetric"
            : baseReq.stretchMode;
      const nextVabsOverride =
        patch.vabsOverrideMmYr !== undefined
          ? patch.vabsOverrideMmYr
          : nextStretchMode === "auto" || nextStretchMode === "asymmetric"
            ? null
            : baseReq.vabsOverrideMmYr;
      const nextVminOverride =
        patch.vminOverrideMmYr !== undefined
          ? patch.vminOverrideMmYr
          : nextStretchMode === "asymmetric"
            ? baseReq.vminOverrideMmYr
            : null;
      const nextVmaxOverride =
        patch.vmaxOverrideMmYr !== undefined
          ? patch.vmaxOverrideMmYr
          : nextStretchMode === "asymmetric"
            ? baseReq.vmaxOverrideMmYr
            : null;
      requestedMapDisplayRef.current = {
        colormap: nextColormap,
        minSpatialCoh: nextMinCoh,
        maxVelocityStdMmYr: nextMaxStd,
        vabsOverrideMmYr: nextVabsOverride,
        stretchMode: nextStretchMode,
        vminOverrideMmYr: nextVminOverride,
        vmaxOverrideMmYr: nextVmaxOverride,
      };
      cancelInsarMapDisplayDebounce();
      const gen = ++insarMapDisplayGenRef.current;
      // Debounce rapid UI interactions (~250ms), cleanly resolve superseded waits,
      // and NEVER mutate rendered legend before the replacement PNG returns from the worker.
      await new Promise<void>((resolve) => {
        const timer = setTimeout(() => {
          insarMapDisplayDebounceRef.current = null;
          resolve();
        }, 250);
        insarMapDisplayDebounceRef.current = {
          timer,
          flushCancel: resolve,
        };
      });
      if (
        insarMapDisplayGenRef.current !== gen ||
        insarMapOverlayActiveIdRef.current !== snapshot.id
      ) {
        return;
      }
      try {
        const ov = (await insarMintpyQueryResult({
          workspace_dir: snapshot.workspaceDir,
          conda_env_path: snapshot.condaEnvPath,
          colormap: nextColormap,
          min_spatial_coh: nextMinCoh,
          max_velocity_std_mm_yr: nextMaxStd,
          vabs_override_mm_yr: nextVabsOverride,
          stretch_mode: nextStretchMode,
          vmin_override_mm_yr: nextStretchMode === "asymmetric" ? nextVminOverride : null,
          vmax_override_mm_yr: nextStretchMode === "asymmetric" ? nextVmaxOverride : null,
        })) as MintpyOverviewData;
        if (
          insarMapDisplayGenRef.current !== gen ||
          insarMapOverlayActiveIdRef.current !== snapshot.id
        ) {
          return;
        }
        const rebuilt = buildInsarMapOverlayFromResult({
          overview: ov,
          workspaceDir: snapshot.workspaceDir,
          condaEnvPath: snapshot.condaEnvPath,
          stackId: snapshot.stackId,
          stackName: snapshot.title,
          sourceKind: snapshot.provenance.sourceKind,
          deramp: snapshot.provenance.deramp,
          troposphere: snapshot.provenance.troposphere,
          topographicResidual: snapshot.provenance.topographicResidual === "true",
        });
        if (!rebuilt) return;
        const mergedOverlay: InsarMapOverlayLayer = {
          ...rebuilt,
          id: snapshot.id,
          visible: snapshot.visible,
          opacity: snapshot.opacity,
          deformationTifPath: snapshot.deformationTifPath ?? rebuilt.deformationTifPath ?? null,
          coherenceTifPath: snapshot.coherenceTifPath ?? rebuilt.coherenceTifPath ?? null,
          provenance: snapshot.provenance,
        };
        setInsarMapOverlay((prev) =>
          prev && prev.id === snapshot.id
            ? {
                ...rebuilt,
                id: prev.id,
                visible: prev.visible,
                opacity: prev.opacity,
                deformationTifPath: prev.deformationTifPath ?? rebuilt.deformationTifPath ?? null,
                coherenceTifPath: prev.coherenceTifPath ?? rebuilt.coherenceTifPath ?? null,
                provenance: prev.provenance,
              }
            : prev,
        );
        // Sync Crameri colormap & stretch metadata into MapLayerRegistry if tracked.
        syncInsarOverlayToUnifiedStore("manual", {
          ...mergedOverlay,
          previewDataUrl: mergedOverlay.pngDataUrl,
          colormap: normalizeVelocityColormap(mergedOverlay.colormap),
        });
      } catch {
        // Keep previous rendered overlay & legend in lockstep on worker failure.
      }
    },
    [cancelInsarMapDisplayDebounce, insarMapOverlay, queryInsarMapPixel],
  );

  useEffect(() => {
    return unifiedMapLayerStore.subscribe(() => {
      if (!insarMapOverlayRegisteredRef.current) return;
      const activeId = insarMapOverlayActiveIdRef.current;
      if (!activeId) return;
      const record = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[activeId];
      if (!record) {
        cancelInsarMapDisplayDebounce();
        insarMapDisplayGenRef.current += 1;
        insarMapOverlayActiveIdRef.current = null;
        insarMapOverlayRegisteredRef.current = false;
        requestedMapDisplayRef.current = null;
        insarMapGenTrackerRef.current.resetOverlay();
        setInsarMapOverlay(null);
        setInsarMapInspectMode("off");
        setInsarMapPixelData(null);
        setInsarMapDinsarPixelData(null);
        setInsarMapInspectError(null);
        setInsarMapCompareRefLalo(null);
        setInsarMapQueryingPixel(false);
        setInsarMapApplyingRef(false);
        return;
      }
      setInsarMapOverlay((prev) => {
        if (!prev || prev.id !== activeId) return prev;
        if (
          prev.visible === record.style.visible &&
          Math.abs(prev.opacity - record.style.opacity) < 1e-6
        ) {
          return prev;
        }
        return { ...prev, visible: record.style.visible, opacity: record.style.opacity };
      });
    });
  }, [cancelInsarMapDisplayDebounce]);

  const insarMapBinding = useMemo<InsarMapOverlayBinding | null>(() => {
    if (!insarMapOverlay) return null;
    return {
      layer: insarMapOverlay,
      inspectMode: insarMapInspectMode,
      pixelData: insarMapPixelData,
      dinsarPixelData: insarMapDinsarPixelData,
      queryingPixel: insarMapQueryingPixel,
      inspectError: insarMapInspectError,
      compareReferenceLalo: insarMapCompareRefLalo,
      fitModel: insarMapFitModel,
      applyingFullRef: insarMapApplyingRef,
      onMapInspectClick: (lat, lon) => void handleInsarMapInspectClick(lat, lon),
      onToggleVisibility: () => {
        const nextVisible = !insarMapOverlay.visible;
        setInsarMapOverlay((prev) =>
          prev ? { ...prev, visible: nextVisible } : null,
        );
        if (insarMapOverlayRegisteredRef.current) {
          unifiedMapLayerStore.setLayerVisibility("manual", insarMapOverlay.id, nextVisible);
        }
      },
      onChangeOpacity: (opacity) => {
        setInsarMapOverlay((prev) => (prev ? { ...prev, opacity } : null));
        if (insarMapOverlayRegisteredRef.current) {
          unifiedMapLayerStore.setLayerOpacity("manual", insarMapOverlay.id, opacity);
        }
      },
      onChangeInspectMode: (mode) => {
        if (mode !== "off") {
          cfGridInspection.setPickingTransectEndpoint(null);
          cfGridInspection.setInspectActive(false);
        }
        setInsarMapInspectMode(mode);
      },
      onLocateLayer: () => {
        setInsarMapFocusRequest((prev) => ({
          bbox: insarMapOverlay.boundsWgs84,
          nonce: (prev?.nonce ?? 0) + 1,
        }));
      },
      onRemoveLayer: () => {
        const removedId = insarMapOverlayActiveIdRef.current ?? insarMapOverlay.id;
        const wasRegistered = insarMapOverlayRegisteredRef.current;
        cancelInsarMapDisplayDebounce();
        insarMapDisplayGenRef.current += 1;
        insarMapOverlayActiveIdRef.current = null;
        insarMapOverlayRegisteredRef.current = false;
        requestedMapDisplayRef.current = null;
        insarMapGenTrackerRef.current.resetOverlay();
        setInsarMapOverlay(null);
        setInsarMapInspectMode("off");
        setInsarMapPixelData(null);
        setInsarMapDinsarPixelData(null);
        setInsarMapInspectError(null);
        setInsarMapCompareRefLalo(null);
        setInsarMapQueryingPixel(false);
        setInsarMapApplyingRef(false);
        if (wasRegistered && removedId) {
          unifiedMapLayerStore.removeLayer("manual", removedId);
        }
      },
      onChangeFitModel: (m) => {
        setInsarMapFitModel(m);
        if (
          insarMapPixelData?.lat != null &&
          insarMapPixelData?.lon != null
        ) {
          void queryInsarMapPixel(
            insarMapOverlay,
            insarMapPixelData.lat,
            insarMapPixelData.lon,
            m,
          );
        }
      },
      onChangeDisplayOptions: (patch) => void handleInsarMapDisplayOptions(patch),
      onSetCompareReference: handleInsarMapSetCompareRef,
      onApplyReferenceToFullMap: (lat, lon) => void handleInsarMapApplyFullRef(lat, lon),
      onResetReference: handleInsarMapResetRef,
      onCloseInspector: () => {
        insarMapGenTrackerRef.current.cancelPixelQuery();
        setInsarMapPixelData(null);
        setInsarMapDinsarPixelData(null);
        setInsarMapInspectError(null);
        setInsarMapQueryingPixel(false);
      },
    };
  }, [
    handleInsarMapApplyFullRef,
    handleInsarMapDisplayOptions,
    handleInsarMapInspectClick,
    handleInsarMapResetRef,
    handleInsarMapSetCompareRef,
    insarMapApplyingRef,
    insarMapCompareRefLalo,
    insarMapDinsarPixelData,
    insarMapFitModel,
    insarMapInspectError,
    insarMapInspectMode,
    insarMapOverlay,
    insarMapPixelData,
    insarMapQueryingPixel,
    queryInsarMapPixel,
  ]);

  const handleSelectAgentBatchFilter = useCallback((filter: "all" | string) => {
    const sid = activeAgentSessionIdRef.current;
    if (!sid) return;
    const updated = setAgentSessionBatchFilter(sid, filter);
    if (updated) {
      setAgentSessionWorkspace(updated);
    }
  }, []);

  const handleAgentActiveSessionChangeIsolated = useCallback(
    (sessionId: string | null) => {
      handoffOrchestrator.switchSession();
      const prevSessionId = activeAgentSessionIdRef.current;
      handleAgentActiveSessionChange(sessionId);
      agentCheckedScenesRef.current.clear();
      setAgentCheckedSceneIds(new Set());
      activeAgentSessionIdRef.current = sessionId;
      setActiveAgentSessionId(sessionId);
      setScopedPendingHandoff((prev) =>
        reconcileScopedWorkbenchHandoffOnSessionChange(prev, sessionId)
      );
      if (!sessionId) {
        // Brand-new draft (`activeSessionId === null`): strictly isolated empty starting point
        setAgentSessionWorkspace(null);
        if (prevSessionId !== null) {
          setAgentDraftWorkspace({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
        }
        return;
      }
      const cached = peekAgentSessionWorkspaceState(sessionId);
      setAgentSessionWorkspace(cached);
      const restoreAgentCheckedFromWorkspace = (ws: AgentSessionWorkspaceState | null | undefined) => {
        const nextChecked = new Set<string>();
        agentCheckedScenesRef.current.clear();
        const batches = ws?.batches ?? [];
        for (const b of batches) {
          const saved =
            peekResultBatchViewState(agentBatchViewKey(sessionId, b.batchId))?.checkedSceneIds ??
            [];
          if (saved.length === 0) continue;
          const savedSet = new Set(saved);
          for (const sc of b.scenes) {
            if (savedSet.has(sc.scene_id)) {
              nextChecked.add(sc.scene_id);
              agentCheckedScenesRef.current.set(sc.scene_id, sc);
            }
          }
        }
        setAgentCheckedSceneIds(nextChecked);
      };
      restoreAgentCheckedFromWorkspace(cached);
      const clearGen = agentSessionClearGenerationsRef.current.current(sessionId);
      void getAgentSessionWorkspaceState(sessionId)
        .then(async (remote) => {
          if (
            activeAgentSessionIdRef.current !== sessionId ||
            agentSessionClearGenerationsRef.current.current(sessionId) !== clearGen ||
            !remote
          ) {
            return;
          }
          setAgentSessionWorkspace(remote);
          restoreAgentCheckedFromWorkspace(remote);
          if (remote.batchId && (!remote.scenes || remote.scenes.length === 0)) {
            await hydrateAgentSessionBatch(sessionId, remote.batchId, 0, remote.resourceId);
            if (
              activeAgentSessionIdRef.current !== sessionId ||
              agentSessionClearGenerationsRef.current.current(sessionId) !== clearGen
            ) {
              return;
            }
            restoreAgentCheckedFromWorkspace(peekAgentSessionWorkspaceState(sessionId));
          }
        })
        .catch(() => {});
    },
    [handleAgentActiveSessionChange, handoffOrchestrator, hydrateAgentSessionBatch]
  );

  const handleAgentSessionTruncated = useCallback(
    async (info: {
      sessionId: string;
      beforeSeq?: number;
      keptBatchIds: string[];
      restoreWorkspace: boolean;
      aoiRestored: boolean;
      workspaceRestored: boolean;
      cancelledTaskIds: string[];
    }) => {
      const sid = info.sessionId;
      if (info.restoreWorkspace) {
        if (typeof info.beforeSeq === "number" && info.beforeSeq > 0) {
          unifiedMapLayerStore.truncateWorkspaceFromSeq(`agent:${sid}`, info.beforeSeq);
        }
        agentSessionClearGenerationsRef.current.bump(sid);
        const remote = await getAgentSessionWorkspaceState(sid).catch(() => null);
        const reconciled = reconcileAgentSessionWorkspaceAfterTruncate(sid, {
          keptBatchIds: info.keptBatchIds,
          remoteState: remote,
          restoreWorkspace: true,
        });
        if (activeAgentSessionIdRef.current === sid) {
          const retainedSceneIds = new Set(
            (reconciled?.scenes ?? []).map((scene) => scene.scene_id)
          );
          setAgentCheckedSceneIds((previous) =>
            new Set([...previous].filter((sceneId) => retainedSceneIds.has(sceneId)))
          );
          agentCheckedScenesRef.current = new Map(
            [...agentCheckedScenesRef.current].filter(([sceneId]) =>
              retainedSceneIds.has(sceneId)
            )
          );
          setAgentSessionWorkspace(reconciled);
        }
        if (
          remote?.batchId &&
          !reconciled?.batches?.some((b) => b.batchId === remote.batchId)
        ) {
          await hydrateAgentSessionBatch(
            sid,
            remote.batchId,
            0,
            remote.resourceId,
            undefined,
            false
          );
        }
      }
      if (info.cancelledTaskIds.length > 0) {
        await taskOverviewSource.refreshNow().catch(() => {});
      }
    },
    [hydrateAgentSessionBatch, taskOverviewSource]
  );

  const handleAgentSessionCreatedSnapshot = useCallback(
    async (newSessionId: string) => {
      const draft = agentDraftWorkspaceRef.current;
      const hasDraftAoi = Boolean(draft.workingAoi || draft.workingGeometry);
      const hasDraftScenes = Boolean(draft.scenes && draft.scenes.length > 0);
      const draftBatchesToImport =
        draft.multiBatches && draft.multiBatches.length > 0
          ? draft.multiBatches
          : draft.sourceBatchId
            ? [
                {
                  sourceBatchId: draft.sourceBatchId,
                  resourceId: draft.resourceId ?? null,
                  scenes: hasDraftScenes ? [...draft.scenes!] : [],
                  totalCount: hasDraftScenes ? (draft.batchTotalCount ?? draft.scenes!.length) : 0,
                  selectedSceneIds: draft.selectedSceneIds ?? [],
                },
              ]
            : [];
      let importedResult:
        | { imported: { batchId: string; totalCount: number; state: AgentSessionWorkspaceState }; state: AgentSessionWorkspaceState }
        | null
        | undefined = null;
      const importedIds: string[] = [];
      for (const item of draftBatchesToImport) {
        const res = await handoffOrchestrator.importBatch(
          () =>
            importAgentWorkbenchBatch({
              sessionId: newSessionId,
              sourceBatchId: item.sourceBatchId,
              sourceResourceId: item.resourceId ?? null,
              selectedSceneIds: item.selectedSceneIds,
              workingAoi: draft.workingAoi,
              workingGeometry: draft.workingGeometry,
              aoiLabel: draft.aoiLabel,
            }),
          (imported) => ({
            imported,
            state: cacheImportedAgentWorkbenchBatch(imported, {
              scenes: [...item.scenes],
              rowStates: new Map<string, RowTaskState>(),
              selectedSceneId: null,
              activeBatchFilter: "all",
            }),
          })
        );
        if (res === undefined) return;
        if (activeAgentSessionIdRef.current && activeAgentSessionIdRef.current !== newSessionId) return;
        importedResult = res;
        importedIds.push(res.imported.batchId);
        copyResultBatchViewState(
          workbenchBatchViewKey(item.sourceBatchId),
          agentBatchViewKey(newSessionId, res.imported.batchId),
        );
        if (item.selectedSceneIds.length > 0) {
          setResultBatchCheckedIds(
            agentBatchViewKey(newSessionId, res.imported.batchId),
            item.selectedSceneIds,
          );
        }
      }
      if (importedResult === undefined) return;
      if (activeAgentSessionIdRef.current && activeAgentSessionIdRef.current !== newSessionId) return;
      const imported = importedResult?.imported ?? null;
      const saved = importedResult?.state ?? await handoffOrchestrator.initializeSession(() =>
        setAgentSessionWorkspaceState(newSessionId, {
          workingAoi: hasDraftAoi ? draft.workingAoi : null,
          workingGeometry: hasDraftAoi ? draft.workingGeometry : null,
          aoiLabel: hasDraftAoi ? draft.aoiLabel : "",
          batchId: null,
          resourceId: hasDraftScenes ? (draft.resourceId ?? null) : null,
          scenes: hasDraftScenes ? [...draft.scenes!] : [],
          rowStates: new Map<string, RowTaskState>(),
          batchTotalCount: hasDraftScenes ? (draft.batchTotalCount ?? draft.scenes!.length) : 0,
          selectedSceneId: null,
          batches: [],
          activeBatchFilter: "all",
        })
      );
      if (saved === undefined) return;
      // Migrate draft smart-reference tracking into the newly created session and clear "draft".
      const draftRefKeys = knownReferenceKeysBySessionRef.current.get("draft");
      if (draftRefKeys && draftRefKeys.size > 0) {
        let sessRefKeys = knownReferenceKeysBySessionRef.current.get(newSessionId);
        if (!sessRefKeys) {
          sessRefKeys = new Set<string>();
          knownReferenceKeysBySessionRef.current.set(newSessionId, sessRefKeys);
        }
        for (const k of draftRefKeys) sessRefKeys.add(k);
        knownReferenceKeysBySessionRef.current.delete("draft");
      }
      const draftBatchIds = syncedBatchIdsBySessionRef.current.get("draft");
      if (draftBatchIds && draftBatchIds.size > 0) {
        let sessBatchIds = syncedBatchIdsBySessionRef.current.get(newSessionId);
        if (!sessBatchIds) {
          sessBatchIds = new Set<string>();
          syncedBatchIdsBySessionRef.current.set(newSessionId, sessBatchIds);
        }
        for (const id of draftBatchIds) sessBatchIds.add(id);
        for (const id of importedIds) sessBatchIds.add(id);
        syncedBatchIdsBySessionRef.current.delete("draft");
      }
      setSmartRefEpoch((v) => v + 1);
      unifiedMapLayerStore.migrateWorkspace("agent:draft", `agent:${newSessionId}`);
      setAgentDraftWorkspace({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
      setScopedPendingHandoff((prev) =>
        imported && prev?.scopeSessionId === null
          ? {
              scopeSessionId: newSessionId,
              snapshot: {
                ...prev.snapshot,
                totalCount:
                  draftBatchesToImport.length >= 2
                    ? draftBatchesToImport.reduce((sum, item) => sum + Math.max(item.totalCount, item.scenes.length), 0)
                    : imported.totalCount,
                importedBatchId: imported.batchId,
                importedBatchIds: importedIds,
                selectedSceneIds: draft.selectedSceneIds ?? prev.snapshot.selectedSceneIds,
              },
            }
          : rebindScopedWorkbenchHandoffOnSessionCreated(prev, newSessionId)
      );
      activeAgentSessionIdRef.current = newSessionId;
      setActiveAgentSessionId(newSessionId);
      setAgentSessionWorkspace(saved);
    },
    [handoffOrchestrator]
  );

  const handleAgentSearchSettled = useCallback(
    async ({ resourceId }: { resourceId: string | null }) => {
      const currentSessionId = activeAgentSessionIdRef.current;
      if (!currentSessionId) return;
      try {
        if (!agentKnownSourceViewsInitializedRef.current) {
          const baselineViews = await getSourceViews();
          agentKnownSourceViewsRef.current = baselineViews;
          agentKnownSourceViewsInitializedRef.current = true;
          return;
        }
        const prevViews = agentKnownSourceViewsRef.current;
        const nextViews = await getSourceViews();
        agentKnownSourceViewsRef.current = nextViews;
        const picked = pickAgentSearchedView(prevViews, nextViews, resourceId);

        // Inside an existing Agent session: update ONLY that session's isolated results!
        if (picked?.batch_id) {
          const safeRevision = typeof picked.revision === "number" ? picked.revision : 0;
          await hydrateAgentSessionBatch(
            currentSessionId,
            picked.batch_id,
            safeRevision,
            picked.resource_id,
            null,
            true
          );
        }
      } catch (err) {
        console.warn("Sync agent searched view error:", err);
      }
    },
    [hydrateAgentSessionBatch]
  );

  const handleAgentSessionBatchSettled = useCallback(
    async (info: {
      sessionId?: string | null;
      batchId: string | null;
      resourceId: string | null;
      loadedCount?: number | null;
      totalCount?: number | null;
      selectThisBatch?: boolean;
    }) => {
      const currentSessionId = info.sessionId ?? activeAgentSessionIdRef.current;
      try {
        const nextViews = await getSourceViews();
        agentKnownSourceViewsRef.current = nextViews;
        agentKnownSourceViewsInitializedRef.current = true;
        const resolvedBatchId = info.batchId ?? null;
        if (!currentSessionId || !resolvedBatchId) {
          return;
        }
        const targetView = nextViews.find((v) => v.batch_id === resolvedBatchId) ?? null;
        const resolvedResourceId = info.resourceId ?? targetView?.resource_id ?? null;
        const resolvedRevision = typeof targetView?.revision === "number" ? targetView.revision : 0;
        await hydrateAgentSessionBatch(
          currentSessionId,
          resolvedBatchId,
          resolvedRevision,
          resolvedResourceId,
          info.totalCount,
          info.selectThisBatch
        );
      } catch (err) {
        console.warn("Sync agent session batch error:", err);
      }
    },
    [hydrateAgentSessionBatch]
  );

  const syncWorkingAoiFromStore = useCallback(async () => {
    const capturedVersion = aoiSelectionVersionRef.current;
    const capturedEpoch = captureWorkingAoiMutationEpoch();
    try {
      const aoiRes = (await getWorkingAoi()) as any;
      if (
        capturedVersion !== aoiSelectionVersionRef.current ||
        capturedEpoch !== captureWorkingAoiMutationEpoch()
      ) {
        return;
      }
      if (!aoiRes || aoiRes.state === "no_aoi" || aoiRes.state === "empty" || !aoiRes.bbox) {
        setWorkingAoiState(null);
        setWorkingGeometry(null);
        setAoiLabel("");
        return;
      }
      const raw = aoiRes.bbox;
      const b: Bbox | null =
        Array.isArray(raw) && raw.length >= 4
          ? {
              west: Number(raw[0]),
              south: Number(raw[1]),
              east: Number(raw[2]),
              north: Number(raw[3]),
            }
          : raw && typeof raw === "object" && typeof raw.west === "number"
            ? (raw as Bbox)
            : null;
      if (!b) {
        setWorkingAoiState(null);
        setWorkingGeometry(null);
        setAoiLabel("");
        return;
      }
      setWorkingAoiState(b);
      setWorkingGeometry(
        aoiRes.geometry && typeof aoiRes.geometry === "object"
          ? (aoiRes.geometry as Record<string, unknown>)
          : null
      );
      setAoiLabel(
        typeof aoiRes.display_name === "string" && aoiRes.display_name.trim().length > 0
          ? aoiRes.display_name.trim()
          : `AOI [${b.west.toFixed(1)}, ${b.south.toFixed(1)}]`
      );
    } catch (err) {
      console.warn("Sync working AOI error:", err);
    }
  }, []);

  const handleAgentSyncWorkingAoi = useCallback(async () => {
    const sid = activeAgentSessionIdRef.current;
    if (sid) {
      const clearGen = agentSessionClearGenerationsRef.current.current(sid);
      const remote = await getAgentSessionWorkspaceState(sid).catch(() => null);
      if (
        activeAgentSessionIdRef.current === sid &&
        agentSessionClearGenerationsRef.current.current(sid) === clearGen &&
        remote
      ) {
        setAgentSessionWorkspace(remote);
      }
    }
  }, []);

  const handleAgentUpdateAoi = useCallback(
    (
      newAoi: Bbox | null,
      aoiName?: string,
      geometry?: Record<string, unknown> | null,
      originatingSessionId?: string | null,
    ) => {
      const sid = activeAgentSessionIdRef.current;
      if (originatingSessionId !== undefined && originatingSessionId !== sid) return;
      const nextLabel = aoiName
        ? translate("mapWorkbench.desktop.updatedSuffix", { name: aoiName })
        : newAoi
          ? translate("mapWorkbench.desktop.updatedAoi")
          : translate("mapWorkbench.desktop.globalView");
      const nextGeo = newAoi
        ? geometry ?? {
            type: "Polygon",
            coordinates: [[
              [newAoi.west, newAoi.south],
              [newAoi.east, newAoi.south],
              [newAoi.east, newAoi.north],
              [newAoi.west, newAoi.north],
              [newAoi.west, newAoi.south],
            ]],
          }
        : null;
      if (sid) {
        void setAgentSessionWorkspaceState(sid, {
          workingAoi: newAoi,
          workingGeometry: nextGeo,
          aoiLabel: nextLabel,
        }).then((saved) => {
          if (activeAgentSessionIdRef.current === sid) setAgentSessionWorkspace(saved);
        });
        return;
      }
      setAgentDraftWorkspace({
        workingAoi: newAoi,
        workingGeometry: nextGeo,
        aoiLabel: newAoi ? nextLabel : "",
      });
    },
    []
  );

  const handleAgentSelectScene = useCallback((sceneId: string | null) => {
    const sid = activeAgentSessionIdRef.current;
    if (sid) {
      void setAgentSessionWorkspaceState(sid, { selectedSceneId: sceneId }).then((saved) => {
        if (activeAgentSessionIdRef.current === sid) setAgentSessionWorkspace(saved);
      });
    }
  }, []);

  const syncWorkingAoiFromStoreRef = useRef(syncWorkingAoiFromStore);
  syncWorkingAoiFromStoreRef.current = syncWorkingAoiFromStore;
  const handleAgentSearchSettledRef = useRef(handleAgentSearchSettled);
  handleAgentSearchSettledRef.current = handleAgentSearchSettled;
  const handleAgentSyncWorkingAoiRef = useRef(handleAgentSyncWorkingAoi);
  handleAgentSyncWorkingAoiRef.current = handleAgentSyncWorkingAoi;

  useEffect(() => {
    let active = true;
    const unsubAoi = subscribeDesktopHostEvent<{ session_id?: string }>(
      "workbench:aoi-changed",
      (payload) => {
        const targetSid =
          typeof payload?.session_id === "string" && payload.session_id.trim()
            ? payload.session_id.trim()
            : null;
        if (targetSid) {
          const clearGen = agentSessionClearGenerationsRef.current.current(targetSid);
          void getAgentSessionWorkspaceState(targetSid)
            .then((remote) => {
              if (
                activeAgentSessionIdRef.current === targetSid &&
                agentSessionClearGenerationsRef.current.current(targetSid) === clearGen &&
                remote
              ) {
                setAgentSessionWorkspace(remote);
              }
            })
            .catch(() => {});
          return;
        }
        if (effectivePageRouteRef.current === "agent" && activeAgentSessionIdRef.current) {
          void handleAgentSyncWorkingAoiRef.current().catch(() => {});
        }
        void syncWorkingAoiFromStoreRef.current().catch(() => {});
      }
    );
    const unsubSearch = subscribeDesktopHostEvent<{ session_id?: string }>(
      "workbench:search-updated",
      (payload) => {
        const targetSid =
          typeof payload?.session_id === "string" && payload.session_id.trim()
            ? payload.session_id.trim()
            : null;
        if (targetSid && activeAgentSessionIdRef.current !== targetSid) {
          return;
        }
        if (!targetSid) {
          // Manual workbench search update without session_id: never inject into Agent sessions or draft.
          return;
        }
        void handleAgentSearchSettledRef.current({ resourceId: null }).catch(() => {});
      }
    );
    const unsubControlPlane = subscribeDesktopHostEvent(
      "eostage:control-plane-updated",
      () => {
        // Silent SSOT refresh: keep available source descriptors synced with
        // the active signed control-plane overlay without showing any toast.
        void listSources()
          .then((nextSources) => {
            if (active && Array.isArray(nextSources) && nextSources.length > 0) {
              setAvailableSources(nextSources);
            }
          })
          .catch(() => {});
      }
    );
    return () => {
      active = false;
      unsubAoi();
      unsubSearch();
      unsubControlPlane();
    };
  }, []);

  const externalMcpNavigateRef = useRef(navigate);
  externalMcpNavigateRef.current = navigate;
  const externalMcpTranslateRef = useRef(translate);
  externalMcpTranslateRef.current = translate;

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeExternalMcpMapLayerLoad({
      targetWorkspace: "manual",
      isActive: () => active,
      hasInspectBridge: () =>
        typeof getDesktopShellBridge().application.inspectLocalGisFile === "function",
      inspectLocalGisFile: (filePath, options) => inspectLocalGisFile(filePath, options),
      pushLocalGisResultToMapLayer: (inspected, workspace) =>
        pushLocalGisResultToMapLayer(
          inspected as Parameters<typeof pushLocalGisResultToMapLayer>[0],
          workspace as MapWorkspaceId,
        ),
      updateMapLayer: (layerId, patch, workspace) => {
        if (patch.title !== undefined) {
          unifiedMapLayerStore.updateLayerMeta(workspace as MapWorkspaceId, layerId, {
            title: patch.title,
          });
        }
        if (patch.opacity !== undefined) {
          unifiedMapLayerStore.setLayerOpacity(workspace as MapWorkspaceId, layerId, patch.opacity);
        }
      },
      registerVectorFallbackLayer: (workspace, layer, options) => {
        unifiedMapLayerStore.upsertLayer(
          workspace as MapWorkspaceId,
          {
            id: layer.id,
            origin: "local_file",
            renderKind: "geojson_vector",
            title: layer.title,
            bbox: layer.bbox ?? undefined,
            pinned: false,
            removable: true,
            reorderable: true,
            style: { visible: true, opacity: 0.95, blendMode: "normal" },
            payload: {
              renderKind: "geojson_vector",
              data: (layer.renderSpec?.data as Record<string, unknown> | undefined) ?? null,
            },
          },
          options,
        );
      },
      onOpenMap: () => {
        setDownloadDrawerOpen(false);
        externalMcpNavigateRef.current("workbench");
      },
      onFocusBounds: (bounds) => {
        manualFocusNonceRef.current += 1;
        setManualFocusBoundsRequest({
          bbox: bounds,
          nonce: manualFocusNonceRef.current,
        });
      },
      onError: (text) => {
        emitTopToast({ tone: "danger", text });
      },
      formatError: (err, fallback) => {
        const msg = extractHyp3ErrorMessage(err);
        return msg && msg.trim() ? msg.trim() : fallback;
      },
      getMessages: () => ({
        rasterPreviewMissing: externalMcpTranslateRef.current(
          "errors.bridgeText.localGisRasterPreviewMissing",
        ),
        readFailed: externalMcpTranslateRef.current(
          "errors.bridgeText.localGisReadFailed",
        ),
        bridgeUnavailable: externalMcpTranslateRef.current(
          "errors.bridgeText.localGisBridgeUnavailable",
        ),
      }),
    })
      .then((fn) => {
        if (!active) {
          fn();
          return;
        }
        unlisten = fn;
      })
      .catch((err) => {
        console.warn("[acp-mcp] failed to subscribe external MCP map layer load:", err);
      });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  // 本地目录选择动作
  const handlePickLocalSlc = useCallback(async () => {
    try {
      const res = await pickDirectory(translate("mapWorkbench.desktop.chooseLocalSlc"));
      if (res && res.ok && res.path) {
        setLocalSlcPath(res.path);
      }
    } catch {}
  }, []);

  const handlePickLocalDem = useCallback(async () => {
    try {
      const res = await pickOpenFile(
        translate("mapWorkbench.desktop.chooseLocalDem"),
        ["tif", "tiff", "hgt", "dem", "bil", "img", "vrt"]
      );
      if (res && res.ok && res.path) {
        setLocalDemPath(res.path);
        const parent = parentDirFromPath(res.path);
        if (parent && !getWorkbenchToolOptions().convertOutputDir.trim()) {
          updateWorkbenchToolOptions({ convertOutputDir: parent });
        }
      }
    } catch {}
  }, []);

  // 规则 2：发起新检索时旧批次保持可浏览，成功切换视图，失败完整保留旧批次并显示错误
  const handleTriggerSearch = useCallback(async (execOpts?: TriggerSearchExecOpts) => {
    const frozenSnap = execOpts?.frozenGeodataSnapshot;
    const frozenXyz = execOpts?.frozenXyzSnapshot;
    const frozenDem = execOpts?.frozenDemSnapshot;
    const frozenOrbit = execOpts?.frozenOrbitSnapshot;
    const explicitWaybackPeriods =
      execOpts && typeof execOpts === "object" && Array.isArray(execOpts.explicitWaybackPeriods)
        ? execOpts.explicitWaybackPeriods
        : undefined;
    const effectiveResourceId =
      frozenSnap?.resourceId ||
      frozenXyz?.resourceId ||
      frozenDem?.resourceId ||
      frozenOrbit?.resourceId ||
      activeResourceId;
    const effectiveScientificMode =
      frozenSnap || frozenXyz
        ? "sar"
        : frozenDem
          ? "dem"
          : frozenOrbit
            ? frozenOrbit.originMode
            : scientificMode;
    const effectiveStartDate = frozenSnap ? frozenSnap.startDate : startDate;
    const effectiveEndDate = frozenSnap
      ? frozenSnap.endDate
      : frozenXyz
        ? frozenXyz.endDate
        : frozenDem
          ? frozenDem.endDate
          : endDate;
    const effectiveAoiLabel = frozenSnap ? frozenSnap.aoiLabel : aoiLabel;
    const effectiveWorkingAoi = frozenSnap
      ? frozenSnap.workingAoi
      : frozenXyz
        ? frozenXyz.aoi
        : frozenDem
          ? frozenDem.workingAoi
          : workingAoi;
    const effectiveWorkingGeometry = frozenSnap
      ? frozenSnap.workingGeometry
      : frozenXyz && frozenXyz.aoiGeometry !== undefined
        ? frozenXyz.aoiGeometry
        : workingGeometry;
    const effectiveOrbitDirection = frozenSnap ? frozenSnap.orbitDirection : orbitDirection;
    const effectiveProductType = frozenSnap ? frozenSnap.productType : productType;
    const isExplicitDownload = Boolean(
      execOpts && typeof execOpts === "object" && "forceDownload" in execOpts && execOpts.forceDownload,
    );
    const capturedWorkbenchBatchId = displayedBatchRef.current;
    const isSilentFallback = Boolean(
      execOpts && typeof execOpts === "object" && "isSilentFallback" in execOpts && execOpts.isSilentFallback,
    );
    const bypassCache = Boolean(
      execOpts && typeof execOpts === "object" && "bypassCache" in execOpts && execOpts.bypassCache,
    );
    const overrideAutoConvertEllipsoid =
      execOpts && typeof execOpts === "object" && "overrideAutoConvertEllipsoid" in execOpts
        ? execOpts.overrideAutoConvertEllipsoid
        : undefined;
    const overrideExportSarscape =
      execOpts && typeof execOpts === "object" && "overrideExportSarscape" in execOpts
        ? execOpts.overrideExportSarscape
        : undefined;
    const explicitTargetItemId =
      execOpts && typeof execOpts === "object" && "targetItemId" in execOpts
        ? execOpts.targetItemId
        : undefined;
    const explicitOverrideOutputDir =
      execOpts && typeof execOpts === "object" && "overrideOutputDir" in execOpts
        ? execOpts.overrideOutputDir?.trim()
        : undefined;
    if (!isExplicitDownload && searchingRef.current && !isSilentFallback) return false;
    const searchToken = !isExplicitDownload
      ? ++searchRunTokenRef.current
      : searchRunTokenRef.current;
    if (!isExplicitDownload) {
      if (!isSilentFallback) {
        silentFallbackAttemptsRef.current.delete(effectiveResourceId);
      }
      searchingRef.current = true;
      activeSearchOwnerRef.current = searchToken;
      setSearching(true);
    }
    const capturedSourceGen = sourceSwitchGenerationRef.current;
    const capturedModeGen = modeSwitchGenerationRef.current;
    const capturedResultVer = geodataResultVersionRef.current;
    const capturedRouteRev = routeGuardRef.current.getRouteRevision();
    const isRouteCurrentForModal = () =>
      isMountedRef.current && routeGuardRef.current.isRouteCurrent(capturedRouteRev);
    const hasFrozenDownload = Boolean(
      isExplicitDownload && (frozenSnap || frozenXyz || frozenDem || frozenOrbit),
    );
    const isCurrentResultContext = () =>
      isMountedRef.current &&
      capturedSourceGen === sourceSwitchGenerationRef.current &&
      capturedModeGen === modeSwitchGenerationRef.current &&
      capturedResultVer === geodataResultVersionRef.current;
    const canUpdateActiveView = () =>
      isMountedRef.current &&
      capturedSourceGen === sourceSwitchGenerationRef.current &&
      capturedModeGen === modeSwitchGenerationRef.current &&
      activeResourceIdRef.current === effectiveResourceId &&
      searchToken === searchRunTokenRef.current;
    const isCurrentSearch = () => (isExplicitDownload && isMountedRef.current) || canUpdateActiveView();
    const finishSearchBusy = () => {
      if (!isExplicitDownload && activeSearchOwnerRef.current === searchToken) {
        activeSearchOwnerRef.current = 0;
        searchingRef.current = false;
        if (isMountedRef.current) {
          setSearching(false);
        }
      }
    };
    const finishCurrentSearchBusy = () => {
      if (canUpdateActiveView()) {
        finishSearchBusy();
      }
    };
    if (!hasFrozenDownload) {
      lastTriggerErrorRef.current = null;
      setSearchError(null);
      setInlineToolResult(null);
      if (!isExplicitDownload) {
        setTaskOutcomeNotice(null);
      }
    }

    const resolveConfiguredNonTmpDir = (toolSpecificDir?: string | null): string =>
      resolvePreferredDownloadDir({
        explicitDir: toolSpecificDir,
        defaultRoot:
          nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
          nonTemporaryOutputDir(storageRootPath),
      });

    const resolveVerifiedDownloadOutputDir = async (
      toolSpecificDir: string,
      optionKey: "openGeodataOutputDir" | "xyzTileOutputDir" | "demOutputDir",
    ): Promise<string | null> => {
      const existing = resolveConfiguredNonTmpDir(toolSpecificDir);
      if (existing) return existing;
      if (isTauriDesktopHost() && !isFixtureBackend()) {
        const picked = await pickDirectory(
          translate("mapWorkbench.desktop.pickDownloadDirTitle"),
          readLastDownloadDir() || undefined,
        );
        if (picked && picked.ok && picked.path && nonTemporaryOutputDir(picked.path)) {
          const cleanPicked = picked.path.trim();
          updateWorkbenchToolOptions({ [optionKey]: cleanPicked });
          rememberLastDownloadDir(cleanPicked);
          return cleanPicked;
        }
      }
      setStorageRequiredPrompt(true);
      return null;
    };

    const isItemAlreadyDownloadedInDir = (itemId: string, targetDir: string): boolean => {
      if (!itemId || !targetDir) return false;
      const cleanDir = targetDir.replace(/[\\/]+$/, "");
      const existingScene = scenesRef.current.find(
        (s) => s.scene_id === itemId || s.product_key === itemId,
      );
      const meta = (existingScene?.native_metadata || {}) as Record<string, unknown>;
      const localFile =
        typeof meta.local_file_path === "string" ? meta.local_file_path.trim() : "";
      const downloadedDir =
        typeof meta.downloaded_dir === "string" ? meta.downloaded_dir.replace(/[\\/]+$/, "") : "";
      const rowState = rowStates.get(itemId);
      if (downloadedDir && downloadedDir === cleanDir && rowState?.task_status === "completed") {
        return true;
      }
      const metaTaskId =
        typeof meta.task_id === "string" && meta.task_id.trim() ? meta.task_id.trim() : null;
      const requiresVerifiedTaskId =
        activeResourceId === "science.mpc.sentinel-1-rtc.v1" ||
        activeResourceId === "geodesy.gem.active-faults.v1";
      const recordedOnDisk =
        meta.task_recorded !== false &&
        (!requiresVerifiedTaskId || metaTaskId !== null);
      if (
        Boolean(meta.already_downloaded) &&
        recordedOnDisk &&
        localFile &&
        (localFile.startsWith(`${cleanDir}/`) || localFile.startsWith(`${cleanDir}\\`))
      ) {
        return true;
      }
      return false;
    };

    const resolveGeeSqlRouteMode = async (
      requireConfiguredForDownload: boolean,
    ): Promise<{ ok: true; sql?: string } | { ok: false; error: string }> => {
      try {
        const statusRes: any = await queryOpenGeodata({ dataset: "gee_account_status" });
        const isConfigured = Boolean(statusRes && statusRes.ok && statusRes.configured === true);
        if (requireConfiguredForDownload && !isConfigured) {
          return {
            ok: false,
            error:
              "GEE_ACCOUNT_REQUIRED: 当前数据集官方裁剪下载需先在「设置 -> 数据服务账号」中配置 Google Earth Engine 云项目凭据",
          };
        }
        return {
          ok: true,
          sql: isConfigured || requireConfiguredForDownload ? "gee_official_rest" : undefined,
        };
      } catch {
        if (requireConfiguredForDownload) {
          return {
            ok: false,
            error:
              "GEE_ACCOUNT_REQUIRED: 当前数据集官方裁剪下载需先在「设置 -> 数据服务账号」中配置 Google Earth Engine 云项目凭据",
          };
        }
        return { ok: true, sql: undefined };
      }
    };

    try {
      // 模式 1: SAR / 光学 / 科学数据检索
      if (effectiveScientificMode === "sar") {
        if (effectiveResourceId === "orbit.sentinel-1.poeorb.v1") {
          if (frozenOrbit && explicitOverrideOutputDir) {
            const targetOrbitDir = explicitOverrideOutputDir;
            const targetScenes = frozenOrbit.targetScenes;
            if (!targetOrbitDir || targetScenes.length === 0) {
              finishSearchBusy();
              return false;
            }
            const startRes = await startOrbitDownloadSnapshot(
              targetOrbitDir,
              targetScenes,
              targetScenes.map((s) => s.scene_id),
              sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            );
            const activeCtx = isCurrentSearch() && isCurrentResultContext();
            if (startRes && startRes.ok) {
              const createdId =
                typeof (startRes as { task_id?: unknown }).task_id === "string"
                  ? (startRes as { task_id: string }).task_id.trim()
                  : "";
              if (execOpts?.prepId && createdId) {
                markPendingPreparationCreated(execOpts.prepId, createdId);
              }
              const okMsg = orbitDownloadResultLine(startRes as Record<string, unknown>, targetScenes.length);
              if (activeCtx) {
                setInlineToolResult({ ok: true, message: okMsg });
                setTaskOutcomeNotice({ tone: "neutral", text: okMsg });
                setDownloadDrawerOpen(true);
              }
              void taskOverviewSource.refreshNow().catch(() => {});
              finishSearchBusy();
              return true;
            }
            const failMsg = orbitDownloadResultLine((startRes ?? {}) as Record<string, unknown>, targetScenes.length);
            lastTriggerErrorRef.current = failMsg;
            if (activeCtx) {
              setInlineToolResult({ ok: false, message: failMsg });
              setSearchError(failMsg);
            }
            finishSearchBusy();
            return false;
          }
          const toolOpts = getWorkbenchToolOptions();
          const effectiveOrbitSub = toolOpts.orbitActiveSubMode ?? orbitSourceType;
          if (effectiveOrbitSub === "local") {
            if (!localSlcPath) {
              const errMsg = translate("mapWorkbench.desktop.chooseLocalSlcRequired");
              setSearchError(errMsg);
              setInlineToolResult({ ok: false, message: errMsg });
              finishCurrentSearchBusy();
              return false;
            }
            const scanRes = (await queryOpenGeodata({
              dataset: "scan_local_slc_dates",
              code: localSlcPath,
            })) as {
              ok?: boolean;
              source_kind?: string;
              s1_scenes?: string[];
              error?: string;
            } | null;
            if (!isCurrentSearch()) {
              finishSearchBusy();
              return false;
            }
            if (!scanRes || !scanRes.ok) {
              const errMsg = scanRes?.error || "未能扫描本地 SLC 目录或 ASF 脚本中的 Sentinel-1 影像。";
              setSearchError(errMsg);
              setInlineToolResult({ ok: false, message: errMsg });
              finishCurrentSearchBusy();
              return false;
            }
            const scannedScenes = buildLocalSlcCandidateScenes(scanRes.s1_scenes ?? []);
            if (scannedScenes.length === 0) {
              const errMsg = "未在所选目录或脚本中识别出 Sentinel-1 (S1A/S1B/S1C/S1D) 影像名称。";
              setSearchError(errMsg);
              setInlineToolResult({ ok: false, message: errMsg });
              finishCurrentSearchBusy();
              return false;
            }
            const matchDir =
              scanRes.source_kind === "script_or_manifest"
                ? nonTemporaryOutputDir(toolOpts.orbitOutputDir) ||
                  parentDirFromPath(localSlcPath) ||
                  nonTemporaryOutputDir(storageRootPath) ||
                  ""
                : localSlcPath;
            const res = matchDir
              ? await matchOrbitsDirectory(matchDir, scannedScenes.slice(0, 100))
              : ({ ok: false, error: "请选择有效的本地轨道目录" } as const);
            if (!isCurrentSearch()) {
              finishSearchBusy();
              return false;
            }
            const ok = Boolean(res && res.ok);
            const report = res && res.ok ? (res.report as { matched?: number; unmatched?: number; results?: Array<{ scene_id?: string; matched?: boolean }> } | undefined) : undefined;
            let msg = toolResultLine("orbit", (res ?? {}) as Record<string, unknown>);
            if (ok && report && typeof report.unmatched === "number" && report.unmatched > 0) {
              const missingIds = Array.isArray(report.results)
                ? report.results.filter((r) => r && r.matched === false && r.scene_id).map((r) => String(r.scene_id))
                : scannedScenes.map((s) => s.scene_id);
              const targetDownloadDir = nonTemporaryOutputDir(toolOpts.orbitOutputDir) || matchDir;
              if (targetDownloadDir && missingIds.length > 0 && workingGeometry && workingAoi) {
                const startRes = await startOrbitDownloadSnapshot(
                  targetDownloadDir,
                  scannedScenes,
                  missingIds.slice(0, 100),
                  sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
                );
                if (!isCurrentSearch()) {
                  finishSearchBusy();
                  return false;
                }
                if (startRes && startRes.ok) {
                  msg = `本地已匹配 ${report.matched ?? 0} 景，已为缺失的 ${missingIds.length} 景创建精密轨道下载任务。`;
                  void taskOverviewSource.refreshNow().catch(() => {});
                } else {
                  msg = `本地已匹配 ${report.matched ?? 0} 景，尚缺 ${report.unmatched} 景（未发布或需绑定 AOI 后补齐）。`;
                }
              } else {
                msg = `本地已匹配 ${report.matched ?? 0} 景，尚缺 ${report.unmatched} 景精密轨道。`;
              }
            }
            setInlineToolResult({ ok, message: msg });
            if (ok) {
              setTaskOutcomeNotice({ tone: "neutral", text: msg });
              setDownloadDrawerOpen(true);
            } else {
              setSearchError(msg);
            }
            finishCurrentSearchBusy();
            return ok;
          }

          if (!effectiveWorkingGeometry || !effectiveWorkingAoi) {
            setSearchError(translate("mapWorkbench.desktop.aoiRequired"));
            finishCurrentSearchBusy();
            return false;
          }

          const isS1Scene = (s: SceneRow) =>
            s.dataset === "science.sentinel-1.standard.v1" ||
            s.dataset === "science.sentinel-1.slc-burst.v1" ||
            String(s.platform || "").toUpperCase().startsWith("S1") ||
            String(s.platform || "").toUpperCase().includes("SENTINEL-1");

          const checkedS1 = checkedScenes.filter(isS1Scene);
          let targetScenes: SceneRow[] = frozenOrbit?.targetScenes
            ? [...frozenOrbit.targetScenes]
            : checkedS1.length > 0
              ? checkedS1
              : scenes.filter(isS1Scene);

          if (targetScenes.length === 0) {
            const existingS1View = batchFor("science.sentinel-1.standard.v1");
            if (existingS1View?.batch_id) {
              const page = await getBatchPage(
                existingS1View.batch_id,
                typeof existingS1View.revision === "number" ? existingS1View.revision : 0,
                0,
                RESULT_PAGE_SIZE,
              );
              if (!isCurrentSearch()) {
                finishSearchBusy();
                return false;
              }
              targetScenes = page.scenes.filter(isS1Scene);
            }
          }

          if (targetScenes.length === 0) {
            const effectiveAoiName =
              aoiLabel && aoiLabel !== translate("mapWorkbench.desktop.globalView")
                ? aoiLabel
                : translate("mapWorkbench.desktop.mapSelectedExtent");
            const s1Req = buildUnifiedSearchRequest({
              resourceId: "science.sentinel-1.standard.v1",
              aoiGeometry: effectiveWorkingGeometry,
              aoiName: effectiveAoiName,
              startDate: effectiveStartDate,
              endDate: effectiveEndDate,
              platforms: ["SENTINEL-1"],
              productType: "SLC",
              polarizations,
              orbitDirection: effectiveOrbitDirection,
              relativeOrbit,
              path,
              frame,
              beamModes,
              lookDirection,
            });
            const s1Progress = await searchStart(s1Req);
            suppressedAoiOnlyResourcesRef.current.delete("science.sentinel-1.standard.v1");
            if (syncedAgentWorkbenchBatchRef.current?.resourceId === "science.sentinel-1.standard.v1") {
              syncedAgentWorkbenchBatchRef.current = null;
            }
            if (!isCurrentSearch()) {
              await cancelCatalogSearch(s1Progress.request_id).catch(() => {});
              finishSearchBusy();
              return false;
            }
            activeSearchIdRef.current = s1Progress.request_id;
            let resolvedBatchId = s1Progress.batch_id;
            let lastTerminal = s1Progress.terminal;
            for (let attempt = 0; attempt < 100 && !resolvedBatchId && !lastTerminal; attempt += 1) {
              await new Promise((resolve) => window.setTimeout(resolve, 300));
              if (!isCurrentSearch()) {
                await cancelCatalogSearch(s1Progress.request_id).catch(() => {});
                finishSearchBusy();
                return false;
              }
              const nextProg = await getSearchProgress(s1Progress.request_id);
              if (!isCurrentSearch()) {
                finishSearchBusy();
                return false;
              }
              resolvedBatchId = nextProg.batch_id;
              lastTerminal = nextProg.terminal;
            }
            activeSearchIdRef.current = null;
            if (resolvedBatchId) {
              const views = await getSourceViews({ fresh: true });
              if (!isCurrentSearch()) {
                finishSearchBusy();
                return false;
              }
              const s1View = views.find((v) => v.batch_id === resolvedBatchId);
              const s1Page = await getBatchPage(
                resolvedBatchId,
                typeof s1View?.revision === "number" ? s1View.revision : 0,
                0,
                RESULT_PAGE_SIZE,
              );
              if (!isCurrentSearch()) {
                finishSearchBusy();
                return false;
              }
              targetScenes = s1Page.scenes;
              if (targetScenes.length > 0) {
                activateNonBatchSceneList(targetScenes);
              }
            }
          }

          if (targetScenes.length === 0) {
            const emptyMsg = "当前研究区与日期范围内未找到匹配的 Sentinel-1 影像，无法解析精密轨道";
            setInlineToolResult({ ok: false, message: emptyMsg });
            setTaskOutcomeNotice({ tone: "neutral", text: emptyMsg });
            finishCurrentSearchBusy();
            return false;
          }

          if (!explicitOverrideOutputDir) {
            const prefillOrbitDir = resolvePreferredDownloadDir({
              defaultRoot:
                nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                nonTemporaryOutputDir(storageRootPath),
            });
            if (!prefillOrbitDir) {
              pendingStorageResumeRef.current = { type: "dem_plan", execOpts };
              setStorageRequiredPrompt(true);
              finishCurrentSearchBusy();
              return false;
            }
            if (!isRouteCurrentForModal()) {
              finishCurrentSearchBusy();
              return false;
            }
            setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
              sourceBatchId: "geodata-direct-orbit",
              sourceBatchRevision: 0,
              selectionScope: targetScenes.length > 1 ? "checked" : "exact_item",
              selectedProductIds: targetScenes.map((s) => s.scene_id),
              frozenResourceId: effectiveResourceId,
              frozenAoiBbox: effectiveWorkingAoi ? { ...effectiveWorkingAoi } : null,
              frozenAoiGeometry: effectiveWorkingGeometry ? structuredClone(effectiveWorkingGeometry) : null,
              frozenSelectedScenes: [...targetScenes],
              acquisition: {
                kind: "generic_sar",
                frozenParameters: {
                  dedicated_geodata: true,
                  dedicated_action: "orbit_download",
                  frozen_orbit_snapshot: {
                    resourceId: "orbit.sentinel-1.poeorb.v1",
                    originMode: "sar",
                    targetScenes,
                  } satisfies FrozenOrbitSnapshot,
                  dataset_label: "Sentinel-1 精密轨道 (POEORB)",
                  resource_id: "orbit.sentinel-1.poeorb.v1",
                  estimated_total_bytes: 0,
                },
              },
              destinationPrefill: prefillOrbitDir,
              layout: "direct",
              taskPolicy: sarDownloadPolicy?.mode || "default",
              concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            }));
            finishCurrentSearchBusy();
            return true;
          }

          const targetOrbitDir = explicitOverrideOutputDir;
          if (!targetOrbitDir) {
            finishCurrentSearchBusy();
            return false;
          }

          const startRes = await startOrbitDownloadSnapshot(
            targetOrbitDir,
            targetScenes,
            targetScenes.map((s) => s.scene_id),
            sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
          );
          if (!isCurrentSearch()) {
            finishSearchBusy();
            return false;
          }
          if (startRes && startRes.ok) {
            const createdId =
              typeof (startRes as { task_id?: unknown }).task_id === "string"
                ? (startRes as { task_id: string }).task_id.trim()
                : "";
            if (execOpts?.prepId && createdId) {
              markPendingPreparationCreated(execOpts.prepId, createdId);
            }
            const okMsg = orbitDownloadResultLine(startRes as Record<string, unknown>, targetScenes.length);
            setInlineToolResult({ ok: true, message: okMsg });
            setTaskOutcomeNotice({ tone: "neutral", text: okMsg });
            void taskOverviewSource.refreshNow().catch(() => {});
            setDownloadDrawerOpen(true);
            finishCurrentSearchBusy();
            return true;
          }
          const failMsg = orbitDownloadResultLine((startRes ?? {}) as Record<string, unknown>, targetScenes.length);
          setInlineToolResult({ ok: false, message: failMsg });
          setSearchError(failMsg);
          finishCurrentSearchBusy();
          return false;
        }

        if (effectiveResourceId === "atmospheric.gacos.ztd.v1") {
          if (!effectiveWorkingGeometry || !effectiveWorkingAoi) {
            setSearchError(translate("mapWorkbench.desktop.aoiRequired"));
            finishCurrentSearchBusy();
            return false;
          }
          const toolOpts = getWorkbenchToolOptions();
          // GACOS 属官网邮件申请制，无需弹窗强制要求用户配置下载目录
          const targetGacosDir = resolveConfiguredNonTmpDir(toolOpts.openGeodataOutputDir) || ".";
          if (!isCurrentSearch()) {
            finishCurrentSearchBusy();
            return false;
          }
          setGacosSubmitting(true);
          try {
            const outcome = await executeStandaloneGacosRequest({
              outputRoot: targetGacosDir,
              manualDatesText: toolOpts.gacosDatesText,
              startDate: effectiveStartDate,
              endDate: effectiveEndDate,
              utcHour: Number.parseInt(toolOpts.gacosUtcHour || "10", 10),
              utcMinute: Number.parseInt(toolOpts.gacosUtcMinute || "0", 10),
              outputFormat: toolOpts.gacosOutputFormat || "geotiff",
              studyAreaName: aoiLabel,
              studyAreaGeometry: effectiveWorkingGeometry,
              studyAreaBbox: effectiveWorkingAoi,
              selectedBatchIndices: selectedGacosBatchIndices ?? undefined,
              onBatchStatusChange: (batchIdx, state) => {
                setGacosBatchStatuses((prev) => {
                  const next = new Map(prev);
                  next.set(batchIdx, state);
                  return next;
                });
              },
            });
            if (!isCurrentSearch()) {
              finishSearchBusy();
              return false;
            }
            if (outcome.ok) {
              setInlineToolResult({ ok: true, message: outcome.message });
              setTaskOutcomeNotice({ tone: "neutral", text: outcome.message });
              void taskOverviewSource.refreshNow().catch(() => {});
              setDownloadDrawerOpen(true);
              finishSearchBusy();
              return true;
            }
            setInlineToolResult({ ok: false, message: outcome.error });
            setSearchError(outcome.error);
            finishSearchBusy();
            return false;
          } finally {
            setGacosSubmitting(false);
          }
        }

        const activeFilterSpec = getDataSourceFilterSpec(effectiveResourceId);
        if (activeFilterSpec.unregistered) {
          const unregErr = `UNREGISTERED_DATA_SOURCE: ${effectiveResourceId}`;
          setSearchError(unregErr);
          finishSearchBusy();
          return false;
        }
        const isGlobalOrbitEphemeris =
          effectiveResourceId === "orbit.nisar.oe.v1" ||
          effectiveResourceId === "orbit.copernicus.pod.v1";
        const isGlobalNoAoiSource = activeFilterSpec.aoiMode === "none";
        const resolvedAoi: Bbox | null =
          effectiveWorkingAoi ??
          (isGlobalNoAoiSource
            ? { west: -180, south: -90, east: 180, north: 90, crs: "EPSG:4326" }
            : null);
        const resolvedGeometry =
          effectiveWorkingGeometry ??
          (isGlobalNoAoiSource && resolvedAoi ? bboxToGeoJsonPolygon(resolvedAoi) : null);
        const frozenXyzAoi = frozenXyz ? frozenXyz.aoi : null;
        const frozenXyzGeometry = frozenXyz
          ? frozenXyz.aoiGeometry ?? bboxToGeoJsonPolygon(frozenXyz.aoi)
          : null;
        const effectiveXyzAoi = frozenXyzAoi ?? resolvedAoi;
        const effectiveXyzGeometry = frozenXyzGeometry ?? resolvedGeometry;

        if (effectiveResourceId === "auxiliary.xyz-tiles.v1") {
          if (!effectiveXyzAoi || !effectiveXyzGeometry) {
            setSearchError(translate("mapWorkbench.desktop.aoiRequired"));
            finishSearchBusy();
            return false;
          }
          const toolOpts = frozenXyz?.toolOptions ?? getWorkbenchToolOptions();
          const xyzAoi = effectiveXyzAoi;
          const xyzGeometry = effectiveXyzGeometry;
          const xyzEndDate = frozenXyz?.endDate ?? endDate;
          const isSingleFileTileArchive =
            toolOpts.xyzTileExportFormat === "mbtiles" ||
            toolOpts.xyzTileExportFormat === "pmtiles";
          const modeFlag =
            frozenXyz?.modeFlag ??
            (isSingleFileTileArchive || !toolOpts.xyzTileStitchMosaic
              ? "nomosaic"
              : "mosaic");
          const pyrFlag = frozenXyz?.pyrFlag ?? (toolOpts.xyzTileBuildPyramids ? "pyramids" : "nopyramids");
          const isWayback = frozenXyz ? frozenXyz.isWayback : toolOpts.xyzTileSource === "esri_wayback";
          const waybackPeriods: WaybackPeriodSelection[] = frozenXyz
            ? (explicitWaybackPeriods && explicitWaybackPeriods.length > 0
                ? explicitWaybackPeriods
                : frozenXyz.waybackPeriods)
            : isWayback
              ? explicitWaybackPeriods && explicitWaybackPeriods.length > 0
                ? explicitWaybackPeriods
                : toolOpts.xyzWaybackSelectedPeriods.length > 0
                  ? toolOpts.xyzWaybackSelectedPeriods
                  : isValidWaybackVersionId(toolOpts.xyzWaybackVersionId)
                    ? [
                        {
                          releaseNum: toolOpts.xyzWaybackVersionId,
                          dateLabel: toolOpts.xyzWaybackVersionId,
                        },
                      ]
                    : []
              : [];
          const xyzLocaleText = WORKBENCH_LOCALE_TEXT[locale].xyz;
          if (
            isWayback &&
            (waybackPeriods.length === 0 ||
              waybackPeriods.some((p) => !isValidWaybackVersionId(p.releaseNum)))
          ) {
            setSearchError(xyzLocaleText.waybackPeriodRequiredErr);
            finishCurrentSearchBusy();
            return false;
          }
          const isCustom = frozenXyz ? frozenXyz.isCustom : toolOpts.xyzTileSource === "custom";
          const customUrl = frozenXyz ? frozenXyz.customUrl : toolOpts.xyzTileCustomUrl.trim();
          const parsedHeadersResult = isCustom
            ? parseCustomTileHeadersText(toolOpts.xyzTileCustomHeadersText, locale)
            : { headers: {}, error: null };
          if (isCustom && parsedHeadersResult.error) {
            setSearchError(
              xyzLocaleText.invalidCustomHeadersErr.replace("{error}", parsedHeadersResult.error),
            );
            finishCurrentSearchBusy();
            return false;
          }
          const customHeaderNames = Object.keys(parsedHeadersResult.headers);
          const requestedCustomHeaders =
            isCustom && customHeaderNames.length > 0 ? parsedHeadersResult.headers : undefined;
          const srcPart =
            frozenXyz?.srcPart ??
            (isCustom
              ? `custom|${toolOpts.xyzTileCoordSys}`
              : toolOpts.xyzTileSource);
          const draftZooms = (opticalDrafts[effectiveResourceId] as { xyz_zooms?: number[] } | undefined)?.xyz_zooms;
          const rawZoomSource = Array.isArray(draftZooms)
            ? draftZooms
            : Array.isArray(toolOpts.xyzTileZooms)
              ? toolOpts.xyzTileZooms
              : [toolOpts.xyzTileZoom];
          const zoomList =
            frozenXyz?.zoomList ??
            Array.from(
              new Set(rawZoomSource.filter((z) => typeof z === "number" && Number.isFinite(z))),
            ).sort((a, b) => a - b);
          const staticMaxZoom = getXyzSourceMaxZoom(toolOpts.xyzTileSource);
          const sourceMaxZoom =
            isWayback &&
            typeof toolOpts.xyzWaybackProbedMaxZoom === "number" &&
            Number.isFinite(toolOpts.xyzWaybackProbedMaxZoom)
              ? Math.min(staticMaxZoom, Math.max(1, Math.round(toolOpts.xyzWaybackProbedMaxZoom)))
              : staticMaxZoom;
          const precheck = estimateXyzTilesForBbox(xyzAoi, zoomList, {
            source: toolOpts.xyzTileSource,
            exportFormat: toolOpts.xyzTileExportFormat,
            stitchMosaic: toolOpts.xyzTileStitchMosaic,
            compression: toolOpts.xyzTileCompression,
            includeOverviews: toolOpts.xyzTileBuildPyramids,
            maxZoomOverride: isWayback ? toolOpts.xyzWaybackProbedMaxZoom : undefined,
            aoiGeometry: xyzGeometry,
            clipToAoi: toolOpts.xyzTileClipToAoi,
            coordSys: toolOpts.xyzTileCoordSys,
            overlaySource: toolOpts.xyzTileOverlaySource,
            customUrl,
            gridSplitMaxPx: toolOpts.xyzTileGridSplitMaxPx ?? null,
          });
          const supportsCustomOutputCrs =
            toolOpts.xyzTileStitchMosaic &&
            !["mbtiles", "pmtiles", "zip", "vrt"].includes(toolOpts.xyzTileExportFormat);
          const requestedOutputCrs = supportsCustomOutputCrs
            ? (toolOpts.xyzTileOutputCrs || "EPSG:3857")
            : undefined;
          const requestedOverlaySource =
            toolOpts.xyzTileOverlaySource && toolOpts.xyzTileOverlaySource !== "none"
              ? toolOpts.xyzTileOverlaySource
              : undefined;
          if (!precheck || zoomList.length === 0 || zoomList.some((z) => z < 1 || z > sourceMaxZoom)) {
            setSearchError(
              zoomList.length === 0
                ? xyzLocaleText.emptyZoomSelectionErr
                : xyzLocaleText.zoomRangeExceededErr
                    .replace("{source}", toolOpts.xyzTileSource)
                    .replace("{maxZoom}", String(sourceMaxZoom)),
            );
            finishCurrentSearchBusy();
            return false;
          }
          if (precheck.exceedsJpegDimensionLimit) {
            setSearchError(
              xyzLocaleText.jpegLimitErr
                .replace("{w}", precheck.maxGridWidthPx.toLocaleString())
                .replace("{h}", precheck.maxGridHeightPx.toLocaleString()),
            );
            finishCurrentSearchBusy();
            return false;
          }
          if (precheck.exceedsHardLimit) {
            setSearchError(
              xyzLocaleText.limitExceededErr
                .replace("{total}", precheck.totalTiles.toLocaleString())
                .replace("{cap}", precheck.maxTilesLimit.toLocaleString()),
            );
            finishCurrentSearchBusy();
            return false;
          }

          if (!explicitOverrideOutputDir) {
            const prefillOut = resolvePreferredDownloadDir({
              defaultRoot:
                nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                nonTemporaryOutputDir(storageRootPath),
            });
            if (!prefillOut) {
              pendingStorageResumeRef.current = { type: "dem_plan", execOpts };
              setStorageRequiredPrompt(true);
              finishCurrentSearchBusy();
              return false;
            }
            const multiSnaps =
              execOpts?.frozenXyzSnapshots && execOpts.frozenXyzSnapshots.length > 1
                ? execOpts.frozenXyzSnapshots
                : undefined;
            const combinedZooms = multiSnaps
              ? Array.from(new Set(multiSnaps.flatMap((s) => s.zoomList))).sort((a, b) => a - b)
              : zoomList;
            const zoomLabel = combinedZooms.map((z) => `Z${z}`).join(",");
            const allWaybackPeriods = multiSnaps
              ? aggregateWaybackGroupPeriods(multiSnaps)
              : waybackPeriods;
            const scaledBatch = isWayback && !multiSnaps
              ? scaleWaybackEstimateForPeriods(precheck, allWaybackPeriods.length)
              : null;
            const aggregateEstimatedBytes = multiSnaps
              ? multiSnaps.reduce((sum, snap) => {
                  const snapEst = estimateXyzTilesForBbox(snap.aoi, snap.zoomList, {
                    source: snap.toolOptions.xyzTileSource,
                    exportFormat: snap.toolOptions.xyzTileExportFormat,
                    stitchMosaic: snap.toolOptions.xyzTileStitchMosaic,
                    compression: snap.toolOptions.xyzTileCompression,
                    includeOverviews: snap.toolOptions.xyzTileBuildPyramids,
                    maxZoomOverride: snap.isWayback ? snap.toolOptions.xyzWaybackProbedMaxZoom : undefined,
                    aoiGeometry: snap.aoiGeometry,
                    clipToAoi: snap.toolOptions.xyzTileClipToAoi,
                    coordSys: snap.toolOptions.xyzTileCoordSys,
                    overlaySource: snap.toolOptions.xyzTileOverlaySource,
                    customUrl: snap.customUrl,
                    gridSplitMaxPx: snap.toolOptions.xyzTileGridSplitMaxPx ?? null,
                  });
                  if (!snapEst) return sum;
                  const mult = snap.isWayback
                    ? Math.max(1, new Set(snap.waybackPeriods.map((p) => p.releaseNum)).size)
                    : 1;
                  return sum + snapEst.totalEstimatedOutputBytes * mult;
                }, 0)
              : scaledBatch
                ? scaledBatch.totalEstimatedOutputBytes
                : precheck.totalEstimatedOutputBytes;
            const confirmProductIds = multiSnaps
              ? multiSnaps.flatMap((snap, idx) =>
                  snap.isWayback && snap.waybackPeriods.length > 0
                    ? snap.waybackPeriods.flatMap((p) => snap.zoomList.map((z) => `wayback-${p.releaseNum}-z${z}-${idx}`))
                    : snap.zoomList.map((z) => `xyz-tile-z${z}-${idx}`),
                )
              : isWayback
                ? allWaybackPeriods.flatMap((p) => zoomList.map((z) => `wayback-${p.releaseNum}-z${z}`))
                : zoomList.map((z) => `xyz-tile-z${z}`);
            const confirmLabel = isWayback
              ? `${humanPreparationTitle("auxiliary.xyz-tiles.v1")} (${allWaybackPeriods.length} 期 · ${zoomLabel})`
              : `${humanPreparationTitle("auxiliary.xyz-tiles.v1")} (${zoomLabel})`;
            const singleSnapshot: FrozenXyzSnapshot = {
              resourceId: "auxiliary.xyz-tiles.v1",
              aoi: { ...xyzAoi },
              aoiGeometry: xyzGeometry ? structuredClone(xyzGeometry) : null,
              endDate: xyzEndDate,
              zoomList: [...zoomList],
              isWayback,
              waybackPeriods: waybackPeriods.map((p) => ({ ...p })),
              isCustom,
              customUrl,
              srcPart,
              modeFlag,
              pyrFlag,
              toolOptions: { ...toolOpts },
            };
            setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
              sourceBatchId: "geodata-direct-auxiliary.xyz-tiles.v1",
              sourceBatchRevision: 0,
              selectionScope: confirmProductIds.length > 1 ? "checked" : "exact_item",
              selectedProductIds: confirmProductIds,
              frozenResourceId: effectiveResourceId,
              frozenAoiBbox: { ...xyzAoi },
              frozenAoiGeometry: xyzGeometry ? structuredClone(xyzGeometry) : null,
              frozenSelectedScenes: execOpts?.frozenSelectedScenes
                ? [...execOpts.frozenSelectedScenes]
                : isWayback
                  ? filterWaybackScenesForPeriods(scenesRef.current, allWaybackPeriods)
                  : [],
              acquisition: {
                kind: "generic_sar",
                frozenParameters: {
                  dedicated_geodata: true,
                  dedicated_action: "xyz_tiles",
                  frozen_xyz_snapshot: singleSnapshot,
                  ...(multiSnaps ? { frozen_xyz_snapshots: multiSnaps } : {}),
                  dataset_label: confirmLabel,
                  resource_id: "auxiliary.xyz-tiles.v1",
                  tile_source_label: humanXyzSourceLabel(toolOpts.xyzTileSource),
                  zoom_label: zoomLabel,
                  export_format: toolOpts.xyzTileExportFormat.toUpperCase(),
                  clip_to_aoi: toolOpts.xyzTileClipToAoi,
                  max_qps: toolOpts.xyzTileMaxQps > 0 ? toolOpts.xyzTileMaxQps : 0,
                  resume: isSingleFileTileArchive ? toolOpts.xyzTileResume : false,
                  output_crs: requestedOutputCrs,
                  overlay_source: requestedOverlaySource,
                  custom_header_names: customHeaderNames.length > 0 ? customHeaderNames : undefined,
                  estimated_total_bytes: aggregateEstimatedBytes,
                },
              },
              destinationPrefill: prefillOut,
              layout: "direct",
              taskPolicy: sarDownloadPolicy?.mode || "default",
              concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            }));
            finishCurrentSearchBusy();
            return true;
          }

          const targetOut = explicitOverrideOutputDir;
          const directSingleSnapshot: FrozenXyzSnapshot = {
            resourceId: "auxiliary.xyz-tiles.v1",
            aoi: { ...xyzAoi },
            aoiGeometry: xyzGeometry ? structuredClone(xyzGeometry) : null,
            endDate: xyzEndDate,
            zoomList: [...zoomList],
            isWayback,
            waybackPeriods: waybackPeriods.map((p) => ({ ...p })),
            isCustom,
            customUrl,
            srcPart,
            modeFlag,
            pyrFlag,
            toolOptions: { ...toolOpts },
          };
          const directPlannerSnaps =
            execOpts?.frozenXyzSnapshots && execOpts.frozenXyzSnapshots.length > 0
              ? execOpts.frozenXyzSnapshots
              : [directSingleSnapshot];
          const directAsyncPlan = planXyzTileAsyncSubmission(directPlannerSnaps, targetOut);
          let directSubmitXyzTaskFn:
            | ((
                spec: import("@/lib/xyzTileProgressStore").XyzTileTaskSpec,
              ) => Promise<import("@/lib/xyzTileProgressStore").SubmitXyzTileTaskResponse>)
            | undefined;
          try {
            directSubmitXyzTaskFn = getDesktopShellBridge().application.xyzTilesSubmitTask;
          } catch {
            directSubmitXyzTaskFn = undefined;
          }
          if (directAsyncPlan.mode === "async" && typeof directSubmitXyzTaskFn === "function") {
            const submitFn = directSubmitXyzTaskFn;
            const cleanTargetOut = targetOut.trim();
            const runDirectAsyncXyzSubmit = async (
              specsToSubmit: readonly import("@/lib/xyzTileProgressStore").XyzTileTaskSpec[],
              dirToken: ReturnType<typeof beginOptimisticLastDownloadDir> | null,
              hadPriorSuccess: boolean = false,
            ) => {
              let remainingSpecs = [...specsToSubmit];
              let anyCreated = hadPriorSuccess;
              let createdInAttempt = 0;
              setDownloadBusy(true);
              try {
                while (remainingSpecs.length > 0) {
                  const spec = remainingSpecs[0]!;
                  const resp = await submitFn(spec);
                  remainingSpecs = remainingSpecs.slice(1);
                  createdInAttempt += 1;
                  anyCreated = true;
                  seedXyzTileProgress(resp.progress);
                }
                rememberLastDownloadDir(cleanTargetOut);
                void taskOverviewSource.refreshNow().catch(() => {});
              } catch (cause) {
                if (anyCreated) {
                  rememberLastDownloadDir(cleanTargetOut);
                  void taskOverviewSource.refreshNow().catch(() => {});
                } else if (dirToken) {
                  rollbackLastDownloadDirIfEpoch(dirToken.epoch, dirToken.previousDir);
                }
                const message =
                  cause instanceof Error && cause.message.trim()
                    ? cause.message
                    : formatBridgeErrorValue(cause);
                const accountAction = resolveAccountActionFromError(cause, effectiveResourceId);
                const errPrepId = `prep-xyz-err-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
                const pendingTail = [...remainingSpecs];
                const failedPrep: DesktopPendingDownloadPreparation = {
                  id: errPrepId,
                  title: humanPreparationTitle(effectiveResourceId),
                  count: pendingTail.length > 0 ? pendingTail.length : specsToSubmit.length,
                  outputRoot: cleanTargetOut,
                  status: "failed",
                  createdAtMs: Date.now(),
                  baselineTaskIds: snapshotBaselineTaskIds(),
                  resourceId: effectiveResourceId,
                  error: message,
                  actionAccountId: accountAction.actionAccountId,
                  actionLabel: accountAction.actionLabel,
                  onRetry: () => {
                    setPendingDownloadPreparations((prev) =>
                      prev.filter((item) => item.id !== errPrepId),
                    );
                    const retryToken =
                      !anyCreated && cleanTargetOut
                        ? beginOptimisticLastDownloadDir(cleanTargetOut)
                        : null;
                    void runDirectAsyncXyzSubmit(
                      pendingTail.length > 0 ? pendingTail : specsToSubmit,
                      retryToken,
                      anyCreated || createdInAttempt > 0,
                    );
                  },
                };
                setPendingDownloadPreparations((prev) => [failedPrep, ...prev]);
                setTaskOutcomeNotice({ tone: "danger", text: message });
              } finally {
                setDownloadBusy(false);
              }
            };
            let needsNativeGis = false;
            let needsGcj02Rectify = false;
            for (const spec of directAsyncPlan.specs) {
              const rectifyGcj02 = Boolean(spec.rectify_gcj02);
              const isGcj02Spec =
                rectifyGcj02 ||
                isGcj02PlannerSource(spec.source_key, spec.custom_url_template || "");
              if (
                requiresNativeGisRuntime({
                  format: spec.export_format,
                  outputCrs: spec.output_crs,
                  isGcj02Source: isGcj02Spec,
                  rectifyGcj02,
                })
              ) {
                needsNativeGis = true;
                if (isGcj02Spec && rectifyGcj02) {
                  needsGcj02Rectify = true;
                }
              }
            }
            if (needsNativeGis) {
              const ready = await ensureRuntimeComponentsReady(
                ["native-gis-runtime"],
                needsGcj02Rectify ? "xyz_gcj02_rectify" : "xyz_tile_stitch",
                {
                  onInstalledContinue: () => {
                    setDownloadDrawerOpen(true);
                    const resumeDirToken = cleanTargetOut
                      ? beginOptimisticLastDownloadDir(cleanTargetOut)
                      : null;
                    return runDirectAsyncXyzSubmit(directAsyncPlan.specs, resumeDirToken, false);
                  },
                },
              );
              if (!ready) {
                finishCurrentSearchBusy();
                return false;
              }
            }
            const directDirToken = cleanTargetOut
              ? beginOptimisticLastDownloadDir(cleanTargetOut)
              : null;
            if (cleanTargetOut) {
              updateWorkbenchToolOptions({ xyzTileOutputDir: cleanTargetOut });
            }
            setDownloadDrawerOpen(true);
            finishCurrentSearchBusy();
            void runDirectAsyncXyzSubmit(directAsyncPlan.specs, directDirToken, false);
            return true;
          }

          const periodList: (WaybackPeriodSelection | null)[] = isWayback
            ? waybackPeriods
            : [null];
          const requestedMaxQps = toolOpts.xyzTileMaxQps > 0 ? toolOpts.xyzTileMaxQps : undefined;
          const requestedResume = isSingleFileTileArchive ? toolOpts.xyzTileResume : undefined;

          const allMapped: SceneRow[] = [];
          const nextRows = new Map<string, RowTaskState>();
          let totalTileCount = 0;
          let lastOkRes: any = null;
          let lastErr: string | null = null;
          let allAlreadyRecorded = true;
          let allTasksRecorded = true;
          let lastRecordErr = "";
          lastXyzProducedOutputRef.current = false;

          const SCIENTIFIC_BUILTIN_XYZ_TEMPLATES: Readonly<Record<string, string>> = {
            arcgis_hillshade:
              "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade/MapServer/tile/{z}/{y}/{x}",
            arcgis_hillshade_dark:
              "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade_Dark/MapServer/tile/{z}/{y}/{x}",
            arcgis_light_gray:
              "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}",
            arcgis_dark_gray:
              "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}",
            arcgis_ocean:
              "https://server.arcgisonline.com/ArcGIS/rest/services/Ocean/World_Ocean_Base/MapServer/tile/{z}/{y}/{x}",
            eox_black_marble:
              "https://tiles.maps.eox.at/wmts/1.0.0/blackmarble_3857/default/g/{z}/{y}/{x}.jpg",
          };
          const singleMultiZoomCall = isSingleFileTileArchive || !toolOpts.xyzTileStitchMosaic;
          for (const period of periodList) {
            const periodSrcPart = period ? `wayback_${period.releaseNum}` : srcPart;
            const scientificBuiltinTemplate =
              !isCustom && !period
                ? SCIENTIFIC_BUILTIN_XYZ_TEMPLATES[periodSrcPart.toLowerCase()]
                : undefined;
            const ipcSrcPart = scientificBuiltinTemplate ? "custom|wgs84" : periodSrcPart;
            const ipcCode = isCustom ? customUrl : scientificBuiltinTemplate;
            const wbSuffix = period ? `_wb_${period.releaseNum}` : "";
            const periodOutDir =
              period && targetOut.trim()
                ? joinOutputSubdir(
                    targetOut,
                    formatWaybackSubfolderName(period.releaseNum, period.dateLabel),
                  )
                : targetOut;

            if (singleMultiZoomCall) {
              const primaryZoom = zoomList[zoomList.length - 1] ?? toolOpts.xyzTileZoom;
              const res: any = await queryOpenGeodata({
                dataset: "xyz_satellite_tiles",
                bbox: [xyzAoi.west, xyzAoi.south, xyzAoi.east, xyzAoi.north],
                aoi_geojson: toolOpts.xyzTileClipToAoi ? xyzGeometry : undefined,
                clip_to_aoi: toolOpts.xyzTileClipToAoi,
                max_qps: requestedMaxQps,
                resume: requestedResume,
                overlay_source: requestedOverlaySource,
                custom_headers: requestedCustomHeaders,
                code: ipcCode,
                year: primaryZoom,
                zooms: zoomList,
                keyword: `${ipcSrcPart}:${primaryZoom}:${modeFlag}:${toolOpts.xyzTileExportFormat}:${toolOpts.xyzTileCompression}:${pyrFlag}`,
                output_path: periodOutDir,
              });
              if (!isCurrentSearch()) {
                finishCurrentSearchBusy();
                return false;
              }
              if (res && res.ok) {
                lastOkRes = res;
                totalTileCount += typeof res.tile_count === "number" ? res.tile_count : 0;
                if (res.task_already_recorded !== true) allAlreadyRecorded = false;
                const realTaskId =
                  res.task_recorded === true && typeof res.task_id === "string" && res.task_id.trim()
                    ? res.task_id.trim()
                    : null;
                if (!realTaskId) {
                  allTasksRecorded = false;
                  lastRecordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                }
                const zoomSuffix = zoomList.map((z) => `z${z}`).join("-");
                const rowProvenance: FrozenXyzSnapshot = {
                  resourceId: "auxiliary.xyz-tiles.v1",
                  aoi: { ...xyzAoi },
                  aoiGeometry: xyzGeometry ? structuredClone(xyzGeometry) : null,
                  endDate: xyzEndDate,
                  zoomList: [...zoomList],
                  isWayback,
                  waybackPeriods: period ? [{ ...period }] : [],
                  isCustom,
                  customUrl,
                  srcPart,
                  modeFlag,
                  pyrFlag,
                  toolOptions: { ...toolOpts },
                };
                const mapped = mapOpenGeodataResponseToScenes(effectiveResourceId, res, xyzAoi, xyzEndDate).map((sc) => {
                  const uniqueId = `${sc.scene_id}_${zoomSuffix}${wbSuffix}`;
                  return {
                    ...sc,
                    scene_id: uniqueId,
                    product_key: uniqueId,
                    product_id: uniqueId,
                    native_metadata: {
                      ...(sc.native_metadata && typeof sc.native_metadata === "object" ? sc.native_metadata : {}),
                      xyz_row_provenance: rowProvenance,
                    },
                  };
                });
                allMapped.push(...mapped);
                if (realTaskId) {
                  for (const sc of mapped) {
                    nextRows.set(sc.scene_id, {
                      item_id: sc.scene_id,
                      task_id: realTaskId,
                      task_status: "completed",
                      item_status: "completed",
                      actions: [],
                    });
                  }
                  if (period) {
                    nextRows.set(`wayback::${period.releaseNum}`, {
                      item_id: `wayback::${period.releaseNum}`,
                      task_id: realTaskId,
                      task_status: "completed",
                      item_status: "completed",
                      actions: [],
                    });
                  }
                }
              } else {
                lastErr = String(res?.error || `瓦片导出未返回可用结果`);
              }
            } else {
              for (const zoom of zoomList) {
                const res: any = await queryOpenGeodata({
                  dataset: "xyz_satellite_tiles",
                  bbox: [xyzAoi.west, xyzAoi.south, xyzAoi.east, xyzAoi.north],
                  aoi_geojson: toolOpts.xyzTileClipToAoi ? xyzGeometry : undefined,
                  clip_to_aoi: toolOpts.xyzTileClipToAoi,
                  max_qps: requestedMaxQps,
                  output_crs: requestedOutputCrs,
                  overlay_source: requestedOverlaySource,
                  custom_headers: requestedCustomHeaders,
                  code: ipcCode,
                  year: zoom,
                  keyword: `${ipcSrcPart}:${zoom}:${modeFlag}:${toolOpts.xyzTileExportFormat}:${toolOpts.xyzTileCompression}:${pyrFlag}`,
                  output_path: periodOutDir,
                });
                if (!isCurrentSearch()) {
                  finishCurrentSearchBusy();
                  return false;
                }
                if (res && res.ok) {
                  lastOkRes = res;
                  totalTileCount += typeof res.tile_count === "number" ? res.tile_count : 0;
                  if (res.task_already_recorded !== true) allAlreadyRecorded = false;
                  const realTaskId =
                    res.task_recorded === true && typeof res.task_id === "string" && res.task_id.trim()
                      ? res.task_id.trim()
                      : null;
                  if (!realTaskId) {
                    allTasksRecorded = false;
                    lastRecordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                  }
                  const rowProvenance: FrozenXyzSnapshot = {
                    resourceId: "auxiliary.xyz-tiles.v1",
                    aoi: { ...xyzAoi },
                    aoiGeometry: xyzGeometry ? structuredClone(xyzGeometry) : null,
                    endDate: xyzEndDate,
                    zoomList: [zoom],
                    isWayback,
                    waybackPeriods: period ? [{ ...period }] : [],
                    isCustom,
                    customUrl,
                    srcPart,
                    modeFlag,
                    pyrFlag,
                    toolOptions: { ...toolOpts },
                  };
                  const mapped = mapOpenGeodataResponseToScenes(effectiveResourceId, res, xyzAoi, xyzEndDate).map((sc) => {
                    const uniqueId =
                      zoomList.length > 1 || period
                        ? `${sc.scene_id}_z${zoom}${wbSuffix}`
                        : sc.scene_id;
                    return {
                      ...sc,
                      scene_id: uniqueId,
                      product_key: uniqueId,
                      product_id: uniqueId,
                      native_metadata: {
                        ...(sc.native_metadata && typeof sc.native_metadata === "object" ? sc.native_metadata : {}),
                        xyz_row_provenance: rowProvenance,
                      },
                    };
                  });
                  allMapped.push(...mapped);
                  if (realTaskId) {
                    for (const sc of mapped) {
                      nextRows.set(sc.scene_id, {
                        item_id: sc.scene_id,
                        task_id: realTaskId,
                        task_status: "completed",
                        item_status: "completed",
                        actions: [],
                      });
                    }
                    if (period) {
                      nextRows.set(`wayback::${period.releaseNum}`, {
                        item_id: `wayback::${period.releaseNum}`,
                        task_id: realTaskId,
                        task_status: "completed",
                        item_status: "completed",
                        actions: [],
                      });
                    }
                  }
                } else {
                  lastErr = String(res?.error || `Z${zoom} 瓦片导出未返回可用结果`);
                }
              }
            }
          }

          if (lastOkRes) {
            lastXyzProducedOutputRef.current = true;
            void taskOverviewSource.refreshNow().catch(() => {});
            const preActivateCtx = isCurrentSearch() && isCurrentResultContext();
            if (preActivateCtx) {
              const keepWaybackRows =
                isWayback && scenesRef.current.some((s) => s.scene_id.startsWith("wayback::"));
              if (keepWaybackRows) {
                setRowStates((prev) => {
                  const merged = new Map(prev);
                  for (const [k, v] of nextRows) {
                    if (k.startsWith("wayback::")) merged.set(k, v);
                  }
                  return merged;
                });
              } else {
                activateNonBatchSceneList(allMapped);
                setRowStates(nextRows);
              }
            }
            const postActivateResultVersion = geodataResultVersionRef.current;
            const isPostActivateCtx = () =>
              preActivateCtx &&
              isCurrentSearch() &&
              capturedSourceGen === sourceSwitchGenerationRef.current &&
              capturedModeGen === modeSwitchGenerationRef.current &&
              geodataResultVersionRef.current === postActivateResultVersion;
            const zoomLabel = zoomList.map((z) => `Z${z}`).join(",");
            const overlay = extractGeodataRasterOverlayFromResponse(
              lastOkRes,
              xyzAoi,
              `${zoomLabel} 卫星瓦片拼接图`,
            );
            if (overlay && isPostActivateCtx()) {
              setGeodataRasterOverlay(overlay);
            }
            const pmtilesPath =
              typeof lastOkRes.pmtiles_path === "string" ? lastOkRes.pmtiles_path.trim() : "";
            if (pmtilesPath && isPostActivateCtx()) {
              const pmGen = (localPmTilesGenRef.current += 1);
              try {
                const inspectFn = getDesktopShellBridge()?.application?.inspectLocalPmTiles;
                if (typeof inspectFn === "function") {
                  const info = await inspectFn(pmtilesPath);
                  if (
                    info &&
                    info.archive_id &&
                    localPmTilesGenRef.current === pmGen &&
                    isPostActivateCtx()
                  ) {
                    setActiveLocalPmTiles(info);
                  }
                }
              } catch {
                // Non-fatal: PMTiles archive was still written to disk cleanly
              }
            }
            const resumedCount =
              typeof lastOkRes.resumed_tile_count === "number" && lastOkRes.resumed_tile_count > 0
                ? lastOkRes.resumed_tile_count
                : 0;
            const resumedMsg = resumedCount > 0 ? `（含断点续传 ${resumedCount} 张）` : "";
            const resolvedMosaicPath = String(
              lastOkRes.pmtiles_path ||
                lastOkRes.mbtiles_path ||
                lastOkRes.zip_archive_path ||
                lastOkRes.exported_mosaic_path ||
                lastOkRes.mosaic_geotiff_path ||
                lastOkRes.mosaic_vrt_path ||
                "",
            );
            const mosaicMsg =
              periodList.length <= 1 && resolvedMosaicPath
                ? ` · 输出文件：${resolvedMosaicPath}`
                : "";
            const shownOutDir =
              periodList.length > 1 && targetOut.trim()
                ? targetOut
                : String(lastOkRes.output_dir || targetOut);
            const okText =
              allAlreadyRecorded
                ? `该瓦片包已存在于目标目录 ${shownOutDir}，无需重复下载`
                : periodList.length > 1
                  ? `已加入下载中心并完成 ${periodList.length} 期历史影像分目录导出（共 ${totalTileCount} 张 ${zoomLabel} 瓦片${resumedMsg}）至 ${shownOutDir}`
                  : `已加入下载中心并下载 ${totalTileCount} 张 ${zoomLabel} 配准瓦片${resumedMsg}至 ${shownOutDir}${mosaicMsg}`;
            if (lastErr) {
              const partialFailMsg = `部分瓦片导出失败（${lastErr}）；其余已完成：${okText}`;
              lastTriggerErrorRef.current = partialFailMsg;
              if (isPostActivateCtx()) {
                setInlineToolResult({ ok: false, message: partialFailMsg });
                setTaskOutcomeNotice({ tone: "danger", text: partialFailMsg });
                setSearchError(partialFailMsg);
              }
            } else if (!allTasksRecorded) {
              const warnText = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                base: okText,
                error: lastRecordErr || translate("mapWorkbench.desktop.taskRecordSaveFailed"),
              });
              lastTriggerErrorRef.current = warnText;
              if (isPostActivateCtx()) {
                setInlineToolResult({ ok: false, message: warnText });
                setTaskOutcomeNotice({ tone: "danger", text: warnText });
              }
            } else if (isPostActivateCtx()) {
              setInlineToolResult({ ok: true, message: okText });
              setTaskOutcomeNotice({ tone: "neutral", text: okText });
            }
          } else {
            const errText = lastErr || "当前区域未返回可用瓦片";
            if (canUpdateActiveView() && isCurrentResultContext()) {
              lastTriggerErrorRef.current = errText;
              setInlineToolResult({ ok: false, message: errText });
              setSearchError(errText);
            }
          }
          finishCurrentSearchBusy();
          return Boolean(lastOkRes?.ok) && allTasksRecorded && !lastErr;
        }

        if (!resolvedGeometry || !resolvedAoi) {
          setSearchError(translate("mapWorkbench.desktop.aoiRequired"));
          finishSearchBusy();
          return false;
        }

        if (isCurrentSearch() && isCurrentResultContext()) {
          setFailoverBanner(null);
        }
        const currentProvider =
          frozenSnap?.datasetProvider || getActiveDatasetProvider(effectiveResourceId);
        const isOpticalGranule =
          effectiveResourceId.startsWith("science.sentinel-2.") ||
          effectiveResourceId.includes("landsat");
        if (!isOpticalGranule && currentProvider === "gee") {
          const toolOpts = frozenSnap?.toolOptions ?? getWorkbenchToolOptions();
          let geeAsset =
            frozenSnap?.geeAssetId ||
            (toolOpts.geeAssetId && toolOpts.geeAssetId !== "ALL"
              ? toolOpts.geeAssetId
              : "COPERNICUS/S2_SR_HARMONIZED");
          if (effectiveResourceId.includes("landsat")) {
            geeAsset = "LANDSAT/LC09/C02/T1_L2";
          } else if (effectiveResourceId.startsWith("science.sentinel-2.")) {
            geeAsset =
              effectiveResourceId === "science.sentinel-2.l1c.v1"
                ? "COPERNICUS/S2_HARMONIZED"
                : "COPERNICUS/S2_SR_HARMONIZED";
          }
          if (!frozenSnap) {
            updateWorkbenchToolOptions({ geeAssetId: geeAsset });
          }
          const geeRoute = await resolveGeeSqlRouteMode(isExplicitDownload);
          if (!geeRoute.ok) {
            lastTriggerErrorRef.current = geeRoute.error;
            if (isCurrentSearch() && isCurrentResultContext()) {
              setInlineToolResult({ ok: false, message: geeRoute.error });
              setSearchError(geeRoute.error);
            }
            finishSearchBusy();
            return false;
          }
          const orbitPreferredDir = isGlobalOrbitEphemeris
            ? (toolOpts.orbitOutputDir || toolOpts.openGeodataOutputDir)
            : toolOpts.openGeodataOutputDir;
          let targetOut: string | undefined =
            explicitOverrideOutputDir || resolveConfiguredNonTmpDir(orbitPreferredDir) || undefined;
          if (isExplicitDownload) {
            const verifiedDir = explicitOverrideOutputDir || await resolveVerifiedDownloadOutputDir(
              orbitPreferredDir,
              "openGeodataOutputDir",
            );
            if (!verifiedDir) {
              finishCurrentSearchBusy();
              return false;
            }
            const candidateId = explicitTargetItemId || scenesRef.current[0]?.scene_id || "";
            if (!explicitOverrideOutputDir && candidateId && isItemAlreadyDownloadedInDir(candidateId, verifiedDir)) {
              const dupMsg = translate("mapWorkbench.desktop.dataAlreadyExistsInDir", { dir: verifiedDir });
              if (isCurrentSearch() && isCurrentResultContext()) {
                setInlineToolResult({ ok: true, message: dupMsg });
                setTaskOutcomeNotice({ tone: "neutral", text: dupMsg });
              }
              finishSearchBusy();
              return false;
            }
            targetOut = verifiedDir;
          }
          const bandToken =
            toolOpts.geeSelectedBand && toolOpts.geeSelectedBand.trim()
              ? `|${toolOpts.geeSelectedBand.trim()}`
              : "";
          const actionSuffix = isExplicitDownload ? "download" : "search";
          const keyword = `${geeAsset}|${effectiveStartDate || ""}..${effectiveEndDate || ""}${bandToken}|${actionSuffix}`;

          const staleRetirementCtx = captureStaleRetirementContext(effectiveResourceId);
          const res: any = await queryOpenGeodata({
            dataset: "gee_catalog",
            bbox: [resolvedAoi.west, resolvedAoi.south, resolvedAoi.east, resolvedAoi.north],
            lat: (resolvedAoi.south + resolvedAoi.north) / 2,
            lng: (resolvedAoi.west + resolvedAoi.east) / 2,
            date: effectiveEndDate || effectiveStartDate,
            start_date: effectiveStartDate || undefined,
            end_date: effectiveEndDate || undefined,
            code: geeAsset,
            osm_tag: explicitTargetItemId || undefined,
            keyword,
            output_path: targetOut,
            sql: geeRoute.sql,
            gee_params: {
              use_availability_check: true,
              max_cloud: toolOpts.geeMaxCloud ?? 30,
              band: toolOpts.geeSelectedBand || undefined,
              sar_polarization: toolOpts.geeSarPolarization || undefined,
              orbit_direction: effectiveOrbitDirection || undefined,
              reducer: toolOpts.geeTemporalStat || "median",
            },
          });
          if (!isExplicitDownload && !isCurrentSearch()) {
            finishSearchBusy();
            return false;
          }
          if (res && res.ok) {
            const mapped = mapOpenGeodataResponseToScenes(effectiveResourceId, res, resolvedAoi, effectiveEndDate || "");
            if (isExplicitDownload) {
              void taskOverviewSource.refreshNow().catch(() => {});
              const savedPath = String(
                res.downloaded_file || res.downloaded_path || res.output_path || "",
              );
              const realTaskId =
                res.task_recorded === true && typeof res.task_id === "string" && res.task_id.trim()
                  ? res.task_id.trim()
                  : null;
              const taskRecorded = realTaskId !== null;
              const activeCtx = isCurrentSearch() && isCurrentResultContext();
              const completedId = String(
                res.target_item_id ||
                  explicitTargetItemId ||
                  mapped[0]?.scene_id ||
                  "",
              );
              const affectedRowIds = Array.from(
                new Set(
                  [explicitTargetItemId, completedId]
                    .map((id) => String(id || "").trim())
                    .filter(Boolean),
                ),
              );
              if (affectedRowIds.length > 0 && taskRecorded && capturedWorkbenchBatchId) {
                pruneWorkbenchCheckedSceneIds(affectedRowIds, capturedWorkbenchBatchId);
              }
              if (!isCurrentSearch() || (!hasFrozenDownload && !activeCtx)) {
                if (!taskRecorded) {
                  const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                  lastTriggerErrorRef.current = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                    base: savedPath || "",
                    error: recordErr,
                  });
                }
                finishCurrentSearchBusy();
                return Boolean(savedPath) && taskRecorded;
              }
              if (!canUpdateActiveView()) {
                if (!taskRecorded) {
                  const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                  const warnMsg = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                    base: savedPath || "",
                    error: recordErr,
                  });
                  lastTriggerErrorRef.current = warnMsg;
                }
                finishCurrentSearchBusy();
                return Boolean(savedPath) && taskRecorded;
              }
              if (activeCtx) {
                if (scenesRef.current.length > 0 && affectedRowIds.length > 0) {
                  setScenes((prev) =>
                    prev.map((sc) =>
                      affectedRowIds.includes(sc.scene_id)
                        ? {
                            ...sc,
                            native_metadata: {
                              ...(sc.native_metadata || {}),
                              already_downloaded: true,
                              local_file_path: savedPath || null,
                              downloaded_dir: targetOut || null,
                              task_id: realTaskId,
                            },
                          }
                        : sc,
                    ),
                  );
                } else {
                  activateNonBatchSceneList(mapped);
                }
                if (affectedRowIds.length > 0 && taskRecorded) {
                  setRowStates((prev) => {
                    const next = new Map(prev);
                    for (const rowId of affectedRowIds) {
                      next.set(rowId, {
                        item_id: rowId,
                        task_id: realTaskId,
                        task_status: "completed",
                        item_status: "completed",
                        actions: [],
                      });
                    }
                    return next;
                  });
                  if (!capturedWorkbenchBatchId) {
                    pruneWorkbenchCheckedSceneIds(affectedRowIds);
                  }
                }
              }
              const doneMsg =
                res.already_exists === true || res.task_already_recorded === true
                  ? translate("mapWorkbench.desktop.dataAlreadyExistsInDir", { dir: targetOut || "" })
                  : translate("mapWorkbench.desktop.geeDownloadSaved", { path: savedPath });
              if (!taskRecorded) {
                const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                const warnMsg = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                  base: doneMsg,
                  error: recordErr,
                });
                lastTriggerErrorRef.current = warnMsg;
                if (activeCtx) {
                  setInlineToolResult({ ok: false, message: warnMsg });
                  setTaskOutcomeNotice({ tone: "danger", text: warnMsg });
                }
              } else if (activeCtx) {
                setInlineToolResult({ ok: true, message: doneMsg });
                setTaskOutcomeNotice({ tone: "neutral", text: doneMsg });
              }
              finishSearchBusy();
              return Boolean(savedPath) && taskRecorded;
            } else {
              if (!isCurrentResultContext()) {
                finishSearchBusy();
                return false;
              }
              lastCompletedGeodataSearchRef.current = {
                resourceId: effectiveResourceId,
                datasetProvider: currentProvider,
                geeAssetId: geeAsset,
                startDate: effectiveStartDate,
                endDate: effectiveEndDate,
                aoiLabel: effectiveAoiLabel,
                workingAoi: effectiveWorkingAoi ?? resolvedAoi,
                workingGeometry: effectiveWorkingGeometry ?? resolvedGeometry ?? null,
                orbitDirection: effectiveOrbitDirection,
                productType: effectiveProductType,
                toolOptions: { ...toolOpts },
              };
              activateNonBatchSceneList(mapped);
              const postActivateResultVersion = geodataResultVersionRef.current;
              const retireOutcome = await persistOrRetireNonBatchSourceView(
                effectiveResourceId,
                mapped,
                {
                  providerId: currentProvider,
                  aoiName: effectiveAoiLabel,
                  aoiGeojson: (effectiveWorkingGeometry ?? resolvedGeometry ?? null) as Record<string, unknown> | null,
                  query: {
                    source_kind: "gee_catalog",
                    gee_asset_id: geeAsset,
                    start_date: effectiveStartDate,
                    end_date: effectiveEndDate,
                  },
                  remoteTotal: mapped.length,
                  ...staleRetirementCtx,
                },
              );
              const isPostActivateCtx = () =>
                canUpdateActiveView() &&
                geodataResultVersionRef.current === postActivateResultVersion;
              if (!isPostActivateCtx()) {
                finishSearchBusy();
                return false;
              }
              const nextRows = new Map<string, RowTaskState>();
              for (const sc of mapped) {
                const meta = (sc.native_metadata || {}) as Record<string, unknown>;
                if (meta.already_downloaded === true) {
                  const metaTaskId =
                    typeof meta.task_id === "string" && meta.task_id.trim()
                      ? meta.task_id.trim()
                      : null;
                  const recordedVerified =
                    meta.task_recorded !== false &&
                    ((effectiveResourceId !== "science.mpc.sentinel-1-rtc.v1" &&
                      effectiveResourceId !== "geodesy.gem.active-faults.v1") ||
                      metaTaskId !== null);
                  if (recordedVerified) {
                    nextRows.set(sc.scene_id, {
                      item_id: sc.scene_id,
                      task_id: metaTaskId,
                      task_status: "completed",
                      item_status: "completed",
                      actions: [],
                    });
                  }
                }
              }
              setRowStates(nextRows);
              const overlay = extractGeodataRasterOverlayFromResponse(
                res,
                resolvedAoi,
                `GEE (${geeAsset})`,
              );
              if (overlay) {
                setGeodataRasterOverlay(overlay);
              }
              const summaryMsg = translate("mapWorkbench.desktop.geeSearchMatched", {
                asset: geeAsset,
                count: mapped.length,
              });
              setInlineToolResult({ ok: true, message: summaryMsg });
              if (retireOutcome.ok) {
                setTaskOutcomeNotice({ tone: "neutral", text: summaryMsg });
              }
              setFailoverBanner(null);
              finishSearchBusy();
              return true;
            }
          } else {
            const errMsg = String(
              res?.error || translate("mapWorkbench.desktop.geeSearchFailed", { asset: geeAsset }),
            );
            lastTriggerErrorRef.current = errMsg;
            if (isCurrentSearch() && isCurrentResultContext()) {
              if (!isExplicitDownload) {
                geodataResultVersionRef.current += 1;
                lastCompletedGeodataSearchRef.current = null;
                displayedBatchRef.current = null;
                setNonBatchScenesActive(false);
                checkedScenesRef.current.clear();
                setCheckedSceneIds(new Set());
                setAllMatchingSelected(false);
                setExcludedSceneIds(new Set());
                setSelectedSceneId(null);
                setScenes([]);
                setBatchTotalCount(null);
                setBatchDelivery(null);
                setRowStates(new Map());
              }
              setInlineToolResult({ ok: false, message: errMsg });
              setSearchError(errMsg);
            }
            finishSearchBusy();
            return false;
          }
        }

        const activeNisarLevel = isNisarLogicalResourceId(effectiveResourceId)
          ? resolveNisarProductLevel(effectiveProductType || (frozenSnap?.toolOptions ?? getWorkbenchToolOptions()).nisarProductLevel)
          : null;
        if (
          activeNisarLevel &&
          isNisarSBandResourceId(effectiveResourceId) &&
          activeNisarLevel === "SME2"
        ) {
          const sBandSme2Msg = translate("mapWorkbench.desktop.nisarSme2LBandOnly");
          lastTriggerErrorRef.current = sBandSme2Msg;
          if (isCurrentSearch() && isCurrentResultContext()) {
            setInlineToolResult({ ok: false, message: sBandSme2Msg });
            setTaskOutcomeNotice({ tone: "neutral", text: sBandSme2Msg });
          }
          finishSearchBusy();
          return false;
        }
        const nisarToolOpts = frozenSnap?.toolOptions ?? getWorkbenchToolOptions();
        const activeNisarTiers: ("validated" | "provisional")[] =
          Array.isArray(nisarToolOpts.nisarReleaseTiers) && nisarToolOpts.nisarReleaseTiers.length > 0
            ? nisarToolOpts.nisarReleaseTiers
            : ["validated", "provisional"];
        const isNisarLBandMultiProduct = Boolean(
          activeNisarLevel &&
          !isNisarSBandResourceId(effectiveResourceId) &&
          (activeNisarLevel !== "RSLC" || activeNisarTiers.includes("validated"))
        );
        const isNisarSBandMultiProduct = Boolean(
          activeNisarLevel &&
          isNisarSBandResourceId(effectiveResourceId) &&
          activeNisarLevel !== "RSLC"
        );
        const dedicatedDataset =
          OPEN_GEODATA_RESOURCE_TO_DATASET[effectiveResourceId] ||
          (isNisarSBandMultiProduct
            ? "bhoonidhi_sband_products"
            : isNisarLBandMultiProduct
              ? "nisar_products"
              : undefined);
        if (dedicatedDataset) {
          const toolOpts = frozenSnap?.toolOptions ?? getWorkbenchToolOptions();
          const sanitizeToken = (raw?: string | null) =>
            String(raw ?? "").replace(/[|\r\n]+/g, "").trim();
          const geeRoute =
            dedicatedDataset === "gee_catalog"
              ? await resolveGeeSqlRouteMode(isExplicitDownload)
              : { ok: true as const, sql: undefined };
          if (!geeRoute.ok) {
            lastTriggerErrorRef.current = geeRoute.error;
            if (isCurrentSearch() && isCurrentResultContext()) {
              setInlineToolResult({ ok: false, message: geeRoute.error });
              setSearchError(geeRoute.error);
            }
            finishSearchBusy();
            return false;
          }
          const frozenRowGeeAsset =
            explicitTargetItemId && frozenSnap?.rowGeeAssets?.[explicitTargetItemId]
              ? frozenSnap.rowGeeAssets[explicitTargetItemId]
              : "";
          const targetRowMeta = explicitTargetItemId
            ? (scenesRef.current.find((sc) => sc.scene_id === explicitTargetItemId)?.native_metadata as Record<string, unknown> | undefined)
            : undefined;
          const rowGeeAsset =
            frozenRowGeeAsset ||
            (typeof targetRowMeta?.gee_asset_id === "string" && targetRowMeta.gee_asset_id.trim()) ||
            (explicitTargetItemId?.startsWith("gee-public::")
              ? explicitTargetItemId.slice("gee-public::".length)
              : "");
          const themeFallbackGeeAsset =
            filterGeePublicCatalog((toolOpts.geeTheme || "all") as GeeCatalogTheme, "")[0]?.assetId ||
            "COPERNICUS/S2_SR_HARMONIZED";
          const effectiveGeeAssetId =
            rowGeeAsset ||
            frozenSnap?.geeAssetId ||
            (toolOpts.geeAssetId && toolOpts.geeAssetId !== "ALL"
              ? toolOpts.geeAssetId
              : themeFallbackGeeAsset);
          const orbitPreferredDir = isGlobalOrbitEphemeris
            ? (toolOpts.orbitOutputDir || toolOpts.openGeodataOutputDir)
            : toolOpts.openGeodataOutputDir;
          let targetOut: string | undefined =
            explicitOverrideOutputDir || resolveConfiguredNonTmpDir(orbitPreferredDir) || undefined;
          if (isExplicitDownload) {
            if (isSourceSearchOnly(effectiveResourceId)) {
              const ssoMsg = translate("mapWorkbench.desktop.enmapSearchOnlyNotice");
              lastTriggerErrorRef.current = ssoMsg;
              if (isCurrentSearch() && isCurrentResultContext()) {
                setInlineToolResult({ ok: false, message: ssoMsg });
                setTaskOutcomeNotice(null);
              }
              finishSearchBusy();
              return false;
            }
            const verifiedDir = explicitOverrideOutputDir || await resolveVerifiedDownloadOutputDir(
              orbitPreferredDir,
              "openGeodataOutputDir",
            );
            if (!verifiedDir) {
              finishCurrentSearchBusy();
              return false;
            }
            const candidateId = explicitTargetItemId || scenesRef.current[0]?.scene_id || "";
            if (!explicitOverrideOutputDir && candidateId && isItemAlreadyDownloadedInDir(candidateId, verifiedDir)) {
              const dupMsg = translate("mapWorkbench.desktop.dataAlreadyExistsInDir", { dir: verifiedDir });
              if (isCurrentSearch()) {
                setInlineToolResult({ ok: true, message: dupMsg });
                setTaskOutcomeNotice({ tone: "neutral", text: dupMsg });
              }
              finishSearchBusy();
              return false;
            }
            targetOut = verifiedDir;
          }
          const actionSuffix = isExplicitDownload && !isSourceSearchOnly(effectiveResourceId) ? "download" : "search";
          const pickSub = (allowed: readonly string[], fallback: string) =>
            allowed.includes(toolOpts.openGeodataSubProduct)
              ? toolOpts.openGeodataSubProduct
              : fallback;
          const geeIsStaticAsset =
            effectiveResourceId === "science.gee.catalog.v1" &&
            isStaticGeeAssetId(effectiveGeeAssetId);
          const openFilterSpec = getDataSourceFilterSpec(effectiveResourceId, {
            isStaticGeeAsset: geeIsStaticAsset,
          });
          let openStartDate = effectiveStartDate;
          let openEndDate = effectiveEndDate;
          if (openFilterSpec.timeMode === "year_range") {
            const [minY, maxY] = openFilterSpec.yearBounds ?? [1985, 2025];
            const rawStartY = Number((openStartDate || "").slice(0, 4));
            const rawEndY = Number((openEndDate || "").slice(0, 4));
            const clampedS =
              Number.isFinite(rawStartY) && rawStartY >= minY && rawStartY <= maxY
                ? rawStartY
                : Math.max(minY, maxY - 5);
            const clampedE =
              Number.isFinite(rawEndY) && rawEndY >= minY && rawEndY <= maxY
                ? Math.max(rawEndY, clampedS)
                : maxY;
            openStartDate = `${clampedS}-01-01`;
            openEndDate = `${Math.max(clampedS, clampedE)}-12-31`;
          }
          const queryDate: string | undefined = openEndDate || openStartDate;
          const singleObsDate: string = openEndDate || openStartDate || queryDate || "";
          const omitDates = openFilterSpec.timeMode === "none";
          const era5Sub = pickSub(["hourly_insar", "hourly_full", "daily_summary"], "hourly_insar");
          const era5SingleEpoch =
            effectiveResourceId === "atmospheric.era5.reanalysis.v1" &&
            (toolOpts.era5TimeMode || "single_epoch") === "single_epoch";
          const isSingleDatePayload =
            openFilterSpec.timeMode === "single_date" || era5SingleEpoch;
          let keyword = omitDates ? actionSuffix : `${openStartDate}..${openEndDate}|${actionSuffix}`;
          const orbitToken =
            effectiveOrbitDirection === "ascending"
              ? "|ASCENDING"
              : effectiveOrbitDirection === "descending"
                ? "|DESCENDING"
                : "";
          const cleanTrack =
            (openFilterSpec.supportsTrack ?? openFilterSpec.supportsTrackFrame)
              ? sanitizeToken(toolOpts.derivedSarTrack)
              : "";
          const cleanFrame =
            (openFilterSpec.supportsFrame ?? openFilterSpec.supportsTrackFrame)
              ? sanitizeToken(toolOpts.derivedSarFrame)
              : "";
          const trackSeg = cleanTrack ? `|track:${cleanTrack}` : "";
          const frameSeg = cleanFrame ? `|frame:${cleanFrame}` : "";
          if (effectiveResourceId === "science.esa.worldcover.v1") {
            keyword = `${pickSub(["v200", "v100"], "v200")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.jrc.gsw.v1") {
            keyword = `${pickSub(["occurrence", "change", "seasonality", "recurrence", "transitions", "extent"], "occurrence")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.alos.palsar-mosaic.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["HH", "HV", "linci", "mask"], "HH")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.modis.ndvi.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["250m_16_days_NDVI", "250m_16_days_EVI", "250m_16_days_VI_Quality"], "250m_16_days_NDVI")}|${actionSuffix}`;
          } else if (effectiveResourceId === "atmospheric.sentinel-5p.l2.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["no2", "ch4", "co", "so2", "o3", "aer_ai"], "no2")}|${actionSuffix}`;
          } else if (effectiveResourceId === "atmospheric.era5.reanalysis.v1") {
            const cleanHour = sanitizeToken(toolOpts.era5UtcHour || "10").padStart(2, "0");
            const era5HourSeg =
              era5SingleEpoch && era5Sub !== "daily_summary"
                ? `|utc_hour:${cleanHour}`
                : "";
            const era5DateSeg = era5SingleEpoch
              ? `${singleObsDate}..${singleObsDate}`
              : `${openStartDate}..${openEndDate}`;
            keyword = `${era5DateSeg}|${era5Sub}${era5HourSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.opera.disp-s1.v1") {
            const sub = pickSub(["DISP-S1", "CSLC-S1", "RTC-S1"], "DISP-S1");
            keyword = `${openStartDate}..${openEndDate}|${sub}${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.opera.rtc-s1.v1") {
            const rtcLayer = pickSub(
              [
                "VV",
                "VH",
                "HH",
                "HV",
                "MASK",
                "STATIC_LOCAL_INCIDENCE",
                "STATIC_INCIDENCE",
                "STATIC_MASK",
                "STATIC_NLK",
                "STATIC_ANF_SIGMA0",
                "STATIC_ANF_BETA0",
              ],
              "VV",
            );
            const dateSeg = rtcLayer.startsWith("STATIC_")
              ? ""
              : `${openStartDate}..${openEndDate}|`;
            keyword = `${dateSeg}layer:${rtcLayer}${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.mpc.sentinel-1-rtc.v1") {
            const rtcPol = pickSub(["VV", "VH", "HH", "HV"], "VV");
            const platSeg =
              toolOpts.mpcS1RtcPlatform && toolOpts.mpcS1RtcPlatform !== "ALL"
                ? `|platform:${toolOpts.mpcS1RtcPlatform}`
                : "";
            const mpcDateSeg =
              openStartDate || openEndDate
                ? `${openStartDate || ""}..${openEndDate || ""}|`
                : "";
            keyword = `${mpcDateSeg}pol:${rtcPol}${orbitToken}${trackSeg}${platSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.aria.s1-gunw.v1") {
            keyword = `${openStartDate}..${openEndDate}|GUNW${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.comet.licsar.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["coherence", "unwrapped", "wrapped", "dem", "all"], "coherence")}${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "event.usgs.earthquake.v1") {
            const minMag = sanitizeToken(toolOpts.usgsMinMagnitude) || "4.5";
            const cleanMaxMag = sanitizeToken(toolOpts.usgsMaxMagnitude);
            const cleanMaxDepth = sanitizeToken(toolOpts.usgsMaxDepthKm);
            const maxMagSeg = cleanMaxMag ? `|maxmag:${cleanMaxMag}` : "";
            const maxDepthSeg = cleanMaxDepth ? `|maxdepth:${cleanMaxDepth}` : "";
            keyword = `${openStartDate}..${openEndDate}|minmag:${minMag}${maxMagSeg}${maxDepthSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "geodesy.ngl.gnss.v1") {
            const cleanAoi = sanitizeToken(effectiveAoiLabel);
            keyword = isExplicitDownload ? `${cleanAoi}|download` : `${cleanAoi}|search`;
          } else if (effectiveResourceId === "geodesy.gem.active-faults.v1") {
            const slipSeg =
              toolOpts.gemSlipType && toolOpts.gemSlipType !== "ALL"
                ? `slip_type:${toolOpts.gemSlipType}`
                : "";
            const rateClean = sanitizeToken(toolOpts.gemMinSlipRate);
            const rateSeg = rateClean ? `min_slip_rate:${rateClean}` : "";
            const qClean = sanitizeToken(toolOpts.gemFaultQuery);
            const qSeg = qClean ? `q:${qClean}` : "";
            keyword = [slipSeg, rateSeg, qSeg, actionSuffix].filter(Boolean).join("|");
          } else if (effectiveResourceId === "ionospheric.igs.gim.v1") {
            keyword = `${singleObsDate}|${pickSub(["COD", "IGS", "JPL", "ESA"], "COD")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.gee.catalog.v1") {
            const bandSeg =
              toolOpts.geeSelectedBand && toolOpts.geeSelectedBand.trim()
                ? `|${sanitizeToken(toolOpts.geeSelectedBand)}`
                : "";
            keyword = geeIsStaticAsset
              ? `${effectiveGeeAssetId}${bandSeg}||${actionSuffix}`
              : `${effectiveGeeAssetId}|${openStartDate}..${openEndDate}${bandSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "orbit.nisar.oe.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["ALL", "POE", "MOE", "NOE", "FOE"], "ALL")}|${actionSuffix}`;
          } else if (effectiveResourceId === "orbit.copernicus.pod.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["ALL", "S2", "S3"], "ALL")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.nasa.black-marble.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["VNP46A3", "VNP46A4", "VNP46A2"], "VNP46A3")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.nasa.emit.l2a.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["EMITL2ARFL", "EMITL2BMIN"], "EMITL2ARFL")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.nasa.ecostress.l2t.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["ECO_L2T_LSTE", "ECO_L2T_LSTE_EMIS", "ECO_L3T_JET"], "ECO_L2T_LSTE")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.swot.l2-hr.hydrology.v1") {
            const swotSub = pickSub(["ALL", "LakeSP", "RiverSP", "Raster"], "ALL");
            keyword = `${openStartDate}..${openEndDate}|${swotSub}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.dlr.enmap.l2a.v1") {
            keyword = `${openStartDate}..${openEndDate}|ENMAP_HSI_L2A|search`;
          } else if (effectiveResourceId === "science.aws.sentinel-1-grd.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["vv", "vh", "hh", "hv"], "vv")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.noaa.aws-weather.v1") {
            keyword = `${openStartDate}..${openEndDate}|${pickSub(["gfs", "goes19", "goes18"], "gfs")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.overture.maps.v1") {
            keyword = `${pickSub(["buildings", "places", "transportation", "divisions", "addresses", "base"], "buildings")}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.usgs.declass.v1") {
            const sub = pickSub(["ALL", "corona2", "declassii", "declassiii"], "ALL");
            const dlFilter = toolOpts.usgsDeclassDownloadableOnly ? "|downloadable_only" : "";
            keyword = `${openStartDate}..${openEndDate}|${sub}${dlFilter}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.isro.eos04.mrs-l2b.v1") {
            const orbitSeg =
              toolOpts.bhoonidhiEos04Orbit && toolOpts.bhoonidhiEos04Orbit !== "ALL"
                ? `|orbit:${toolOpts.bhoonidhiEos04Orbit}`
                : "";
            const polSeg =
              toolOpts.bhoonidhiEos04Polarization && toolOpts.bhoonidhiEos04Polarization !== "ALL"
                ? `|pol:${toolOpts.bhoonidhiEos04Polarization}`
                : "";
            const lookSeg =
              toolOpts.bhoonidhiEos04LookDirection && toolOpts.bhoonidhiEos04LookDirection !== "ALL"
                ? `|look:${toolOpts.bhoonidhiEos04LookDirection}`
                : "";
            keyword = `${openStartDate}..${openEndDate}${orbitSeg}${polSeg}${lookSeg}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.isro.resourcesat.liss4.v1") {
            const sub = pickSub(
              ["ALL", "ResourceSat-2A_LISS4-MX70_L2", "ResourceSat-2_LISS4-MX70_L2"],
              "ALL",
            );
            keyword = `${openStartDate}..${openEndDate}|${sub}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.isro.irs1a.liss.v1") {
            const sub = pickSub(["ALL", "IRS-1A_LISS-2_L2", "IRS-1A_LISS-1_L2"], "ALL");
            keyword = `${openStartDate}..${openEndDate}|${sub}|${actionSuffix}`;
          } else if (effectiveResourceId === "science.isro.eos04.sm.v1") {
            keyword = `${openStartDate}..${openEndDate}|${actionSuffix}`;
          } else if (
            dedicatedDataset === "nisar_products" ||
            dedicatedDataset === "bhoonidhi_sband_products"
          ) {
            const tierSpec =
              dedicatedDataset === "nisar_products"
                ? `|tier:${activeNisarTiers.join(",")}`
                : "";
            keyword = `${openStartDate}..${openEndDate}|${activeNisarLevel || "GCOV"}${tierSpec}${orbitToken}|${actionSuffix}`;
          }

          const isAwsOpenGeodataDataset =
            dedicatedDataset === "aws_sentinel1_grd" ||
            dedicatedDataset === "noaa_aws_weather" ||
            dedicatedDataset === "overture_maps";
          const usesCompositeRowIdentity =
            effectiveResourceId.startsWith("science.isro.") ||
            effectiveResourceId === "science.opera.rtc-s1.v1" ||
            effectiveResourceId === "science.mpc.sentinel-1-rtc.v1";
          const isExplicitToolNameDataset =
            isAwsOpenGeodataDataset ||
            usesCompositeRowIdentity ||
            dedicatedDataset === "gem_active_faults";
          const staleRetirementCtx = captureStaleRetirementContext(effectiveResourceId);
          const res: any = await queryOpenGeodata({
            dataset: dedicatedDataset,
            bbox: [resolvedAoi.west, resolvedAoi.south, resolvedAoi.east, resolvedAoi.north],
            aoi_geojson: resolvedGeometry ?? undefined,
            lat: (resolvedAoi.south + resolvedAoi.north) / 2,
            lng: (resolvedAoi.west + resolvedAoi.east) / 2,
            date: omitDates
              ? undefined
              : isSingleDatePayload
                ? singleObsDate || undefined
                : queryDate,
            start_date: omitDates
              ? undefined
              : isSingleDatePayload
                ? singleObsDate || undefined
                : (openStartDate || undefined),
            end_date: omitDates
              ? undefined
              : isSingleDatePayload
                ? singleObsDate || undefined
                : (openEndDate || undefined),
            code:
              effectiveResourceId === "science.gee.catalog.v1"
                ? effectiveGeeAssetId
                : (effectiveResourceId === "science.usgs.declass.v1" || usesCompositeRowIdentity) &&
                    isExplicitDownload &&
                    explicitTargetItemId
                  ? (() => {
                      const frozenAlias = frozenSnap?.datasetAliases?.[explicitTargetItemId];
                      if (frozenAlias) return frozenAlias;
                      const targetScene =
                        scenesRef.current.find(
                          (s) =>
                            s.scene_id === explicitTargetItemId ||
                            s.product_key === explicitTargetItemId,
                        ) ?? checkedScenesRef.current.get(explicitTargetItemId);
                      const metaObj = targetScene?.native_metadata as
                        | Record<string, unknown>
                        | undefined;
                      const alias = metaObj?.dataset_alias ?? metaObj?.layer ?? metaObj?.collection;
                      return typeof alias === "string" && alias.trim() ? alias.trim() : undefined;
                    })()
                  : undefined,
            osm_tag: (() => {
              if (!explicitTargetItemId) return undefined;
              if (usesCompositeRowIdentity) {
                const frozenRawId = frozenSnap?.rawItemIds?.[explicitTargetItemId];
                if (frozenRawId) return frozenRawId;
                const targetScene =
                  scenesRef.current.find(
                    (s) =>
                      s.scene_id === explicitTargetItemId ||
                      s.product_key === explicitTargetItemId,
                  ) ?? checkedScenesRef.current.get(explicitTargetItemId);
                const rawId = (targetScene?.native_metadata as Record<string, unknown> | undefined)?.id;
                if (typeof rawId === "string" && rawId.trim()) return rawId.trim();
                const sepIdx = explicitTargetItemId.indexOf("::");
                if (sepIdx > 0) return explicitTargetItemId.slice(sepIdx + 2);
              }
              return explicitTargetItemId;
            })(),
            keyword,
            tool_name: isExplicitToolNameDataset
              ? (isExplicitDownload ? "download" : "search")
              : undefined,
            output_path:
              isAwsOpenGeodataDataset && !isExplicitDownload ? undefined : targetOut,
            sql: geeRoute.sql,
            ...(dedicatedDataset === "gee_catalog"
              ? {
                  gee_params: {
                    use_availability_check: true,
                    max_cloud: toolOpts.geeMaxCloud ?? 30,
                    band: toolOpts.geeSelectedBand || undefined,
                    sar_polarization: toolOpts.geeSarPolarization || undefined,
                    orbit_direction: effectiveOrbitDirection || undefined,
                    reducer: toolOpts.geeTemporalStat || "median",
                  },
                }
              : dedicatedDataset === "swot_l2_hydrology"
                ? {
                    gee_params: {
                      subproduct: pickSub(["ALL", "LakeSP", "RiverSP", "Raster"], "ALL"),
                      subtype:
                        toolOpts.swotSubtype && toolOpts.swotSubtype !== "ALL"
                          ? toolOpts.swotSubtype
                          : undefined,
                      cycle: toolOpts.swotCycle?.trim() ? Number(toolOpts.swotCycle.trim()) : undefined,
                      pass: toolOpts.swotPass?.trim() ? Number(toolOpts.swotPass.trim()) : undefined,
                      continent_code:
                        pickSub(["ALL", "LakeSP", "RiverSP", "Raster"], "ALL") !== "Raster" &&
                        toolOpts.swotContinent &&
                        toolOpts.swotContinent !== "ALL"
                          ? toolOpts.swotContinent
                          : undefined,
                    },
                  }
                : {}),
          });
          if (isExplicitDownload) {
            void taskOverviewSource.refreshNow().catch(() => {});
          }
          if (!isExplicitDownload && !isCurrentSearch()) {
            finishSearchBusy();
            return false;
          }
          if (res && res.ok) {
            const mapped = mapOpenGeodataResponseToScenes(
              effectiveResourceId,
              res,
              resolvedAoi,
              openFilterSpec.timeMode === "none" ? "" : openEndDate,
            );
            if (isExplicitDownload) {
              const savedPath = String(
                res.downloaded_file || res.downloaded_path || res.output_path || "",
              );
              const realTaskId =
                res.task_recorded === true && typeof res.task_id === "string" && res.task_id.trim()
                  ? res.task_id.trim()
                  : null;
              const taskRecorded = realTaskId !== null;
              const activeCtx = isCurrentSearch() && isCurrentResultContext();
              const completedId = String(
                res.target_item_id ||
                  explicitTargetItemId ||
                  mapped[0]?.scene_id ||
                  "",
              );
              const affectedRowIds = Array.from(
                new Set(
                  [explicitTargetItemId, completedId]
                    .map((id) => String(id || "").trim())
                    .filter(Boolean),
                ),
              );
              if (affectedRowIds.length > 0 && taskRecorded && capturedWorkbenchBatchId) {
                pruneWorkbenchCheckedSceneIds(affectedRowIds, capturedWorkbenchBatchId);
              }
              if (!isCurrentSearch() || (!hasFrozenDownload && !activeCtx)) {
                if (!taskRecorded) {
                  const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                  lastTriggerErrorRef.current = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                    base: savedPath || "",
                    error: recordErr,
                  });
                }
                finishCurrentSearchBusy();
                return Boolean(savedPath) && taskRecorded;
              }
              if (!canUpdateActiveView()) {
                if (!taskRecorded) {
                  const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                  const warnMsg = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                    base: savedPath || "",
                    error: recordErr,
                  });
                  lastTriggerErrorRef.current = warnMsg;
                }
                finishCurrentSearchBusy();
                return Boolean(savedPath) && taskRecorded;
              }
              if (activeCtx) {
                if (scenesRef.current.length > 0 && affectedRowIds.length > 0) {
                  setScenes((prev) =>
                    prev.map((sc) =>
                      affectedRowIds.includes(sc.scene_id)
                        ? {
                            ...sc,
                            native_metadata: {
                              ...(sc.native_metadata || {}),
                              already_downloaded: true,
                              local_file_path: savedPath || null,
                              downloaded_dir: targetOut || null,
                              task_id: realTaskId,
                            },
                          }
                        : sc,
                    ),
                  );
                } else {
                  activateNonBatchSceneList(mapped);
                }
                if (affectedRowIds.length > 0 && taskRecorded) {
                  setSelectedSceneId(affectedRowIds[0]);
                  setRowStates((prev) => {
                    const next = new Map(prev);
                    for (const rowId of affectedRowIds) {
                      next.set(rowId, {
                        item_id: rowId,
                        task_id: realTaskId,
                        task_status: "completed",
                        item_status: "completed",
                        actions: [],
                      });
                    }
                    return next;
                  });
                  if (!capturedWorkbenchBatchId) {
                    pruneWorkbenchCheckedSceneIds(affectedRowIds);
                  }
                }
              }
              const localizedActiveSourceName = localizedSourceDisplayName(effectiveResourceId, locale);
              const doneMsg =
                res.already_exists === true || res.task_already_recorded === true
                  ? translate("mapWorkbench.desktop.dataAlreadyExistsInDir", { dir: targetOut || "" })
                  : translate("mapWorkbench.desktop.dedicatedDownloadSaved", {
                      source: localizedActiveSourceName,
                      path: savedPath,
                    });
              if (!taskRecorded) {
                const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
                const warnMsg = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                  base: doneMsg,
                  error: recordErr,
                });
                lastTriggerErrorRef.current = warnMsg;
                if (activeCtx) {
                  setInlineToolResult({ ok: false, message: warnMsg });
                  setTaskOutcomeNotice({ tone: "danger", text: warnMsg });
                }
              } else if (activeCtx) {
                setInlineToolResult({ ok: true, message: doneMsg });
                setTaskOutcomeNotice({ tone: "neutral", text: doneMsg });
              }
              finishSearchBusy();
              return Boolean(savedPath) && taskRecorded;
            } else {
              if (!isCurrentResultContext()) {
                finishSearchBusy();
                return false;
              }
              const datasetAliases: Record<string, string> = {};
              const rawItemIds: Record<string, string> = {};
              for (const sc of mapped) {
                const metaObj = sc.native_metadata as Record<string, unknown> | undefined;
                const alias = metaObj?.dataset_alias;
                if (typeof alias === "string" && alias.trim()) {
                  datasetAliases[sc.scene_id] = alias.trim();
                }
                const rawId = metaObj?.id;
                if (typeof rawId === "string" && rawId.trim()) {
                  rawItemIds[sc.scene_id] = rawId.trim();
                }
              }
              lastCompletedGeodataSearchRef.current = {
                resourceId: effectiveResourceId,
                datasetProvider: getActiveDatasetProvider(effectiveResourceId),
                geeAssetId: effectiveGeeAssetId,
                ...(Object.keys(datasetAliases).length > 0 ? { datasetAliases } : {}),
                ...(Object.keys(rawItemIds).length > 0 ? { rawItemIds } : {}),
                startDate: openStartDate,
                endDate: openEndDate,
                aoiLabel: effectiveAoiLabel,
                workingAoi: effectiveWorkingAoi ?? resolvedAoi,
                workingGeometry: effectiveWorkingGeometry ?? resolvedGeometry ?? null,
                orbitDirection: effectiveOrbitDirection,
                productType: effectiveProductType,
                toolOptions: { ...toolOpts },
              };
              activateNonBatchSceneList(mapped);
              const postActivateResultVersion = geodataResultVersionRef.current;
              const retireOutcome = await persistOrRetireNonBatchSourceView(
                effectiveResourceId,
                mapped,
                {
                  providerId: getActiveDatasetProvider(effectiveResourceId),
                  aoiName: effectiveAoiLabel,
                  aoiGeojson: (effectiveWorkingGeometry ?? resolvedGeometry ?? null) as Record<string, unknown> | null,
                  query: {
                    source_kind: dedicatedDataset,
                    start_date: openStartDate,
                    end_date: openEndDate,
                    ...(activeNisarLevel ? { nisar_level: activeNisarLevel } : {}),
                    ...((res as { pagination_truncated?: unknown }).pagination_truncated === true
                      ? { cmr_pagination_truncated: true }
                      : {}),
                  },
                  // SWOT CMR search responses report the authoritative hit count
                  // as `cmr_hits` (with `pagination_truncated`), not `total`:
                  // never present a truncated page count as the full total.
                  remoteTotal:
                    typeof res.total === "number" && Number.isFinite(res.total)
                      ? res.total
                      : typeof (res as { cmr_hits?: unknown }).cmr_hits === "number" &&
                          Number.isFinite((res as { cmr_hits?: number }).cmr_hits)
                        ? ((res as { cmr_hits?: number }).cmr_hits as number)
                        : mapped.length,
                  ...staleRetirementCtx,
                },
              );
              const isPostActivateCtx = () =>
                canUpdateActiveView() &&
                geodataResultVersionRef.current === postActivateResultVersion;
              if (!isPostActivateCtx()) {
                finishSearchBusy();
                return false;
              }
              const nextRows = new Map<string, RowTaskState>();
              for (const sc of mapped) {
                const meta = (sc.native_metadata || {}) as Record<string, unknown>;
                if (meta.already_downloaded === true) {
                  const metaTaskId =
                    typeof meta.task_id === "string" && meta.task_id.trim()
                      ? meta.task_id.trim()
                      : null;
                  const recordedVerified =
                    meta.task_recorded !== false &&
                    ((effectiveResourceId !== "science.mpc.sentinel-1-rtc.v1" &&
                      effectiveResourceId !== "geodesy.gem.active-faults.v1") ||
                      metaTaskId !== null);
                  if (recordedVerified) {
                    nextRows.set(sc.scene_id, {
                      item_id: sc.scene_id,
                      task_id: metaTaskId,
                      task_status: "completed",
                      item_status: "completed",
                      actions: [],
                    });
                  }
                }
              }
              setRowStates(nextRows);
              const localizedActiveSourceName = localizedSourceDisplayName(effectiveResourceId, locale);
              const overlay = extractGeodataRasterOverlayFromResponse(
                res,
                resolvedAoi,
                effectiveResourceId === "science.gee.catalog.v1"
                  ? `GEE (${effectiveGeeAssetId})`
                  : localizedActiveSourceName,
              );
              const hasRowLevelPreview =
                effectiveResourceId !== "science.gee.catalog.v1" &&
                mapped.some(
                  (s) =>
                    !s.scene_id.startsWith("gee-composite::") &&
                    !s.scene_id.startsWith("gee-scene::") &&
                    !s.scene_id.startsWith("wayback::") &&
                    canSceneShowMapPreview(s),
                );
              if (
                overlay &&
                effectiveResourceId !== SWOT_L2_HYDROLOGY_RESOURCE_ID &&
                (!hasRowLevelPreview || Boolean(overlay.tileUrlTemplate))
              ) {
                setGeodataRasterOverlay(overlay);
              } else if (hasRowLevelPreview) {
                setGeodataRasterOverlay(null);
              }
              const authHint =
                mapped.length > 0 &&
                (effectiveResourceId === "science.opera.disp-s1.v1"
                  || effectiveResourceId === "science.opera.rtc-s1.v1"
                  || effectiveResourceId === "science.aria.s1-gunw.v1"
                  || effectiveResourceId === "science.nasa.black-marble.v1"
                  || effectiveResourceId === "science.nasa.emit.l2a.v1"
                  || effectiveResourceId === "science.nasa.ecostress.l2t.v1"
                  || effectiveResourceId === "science.swot.l2-hr.hydrology.v1")
                  ? translate("mapWorkbench.desktop.authHintEarthdataScience")
                  : mapped.length > 0 && effectiveResourceId === "science.dlr.enmap.l2a.v1"
                  ? translate("mapWorkbench.desktop.authHintDlrEnmap")
                  : mapped.length > 0 && effectiveResourceId === "orbit.nisar.oe.v1"
                  ? translate("mapWorkbench.desktop.authHintNisarOrbit")
                  : mapped.length > 0 && effectiveResourceId === "orbit.copernicus.pod.v1"
                  ? translate("mapWorkbench.desktop.authHintCdsePod")
                  : mapped.length > 0 && effectiveResourceId.startsWith("science.isro.")
                  ? translate("mapWorkbench.desktop.authHintBhoonidhiScience")
                  : "";
              const emptyReason =
                locale === "zh-CN"
                  ? (typeof res.empty_reason_zh === "string" && res.empty_reason_zh.trim()
                      ? res.empty_reason_zh.trim()
                      : null)
                  : (typeof res.empty_reason_en === "string" && res.empty_reason_en.trim()
                      ? res.empty_reason_en.trim()
                      : null);
              const effectiveSourceTitle =
                (dedicatedDataset === "nisar_products" || dedicatedDataset === "bhoonidhi_sband_products") &&
                activeNisarLevel
                  ? translate("mapWorkbench.desktop.nisarBandLevelTitle", {
                      band: translate(
                        isNisarSBandResourceId(effectiveResourceId)
                          ? "mapWorkbench.desktop.nisarSBandLabel"
                          : "mapWorkbench.desktop.nisarLBandLabel",
                      ),
                      level: activeNisarLevel,
                    })
                  : localizedActiveSourceName;
              const summaryMsg =
                mapped.length === 0
                  ? (emptyReason || translate("mapWorkbench.desktop.dedicatedSearchEmpty", { source: effectiveSourceTitle }))
                  : translate("mapWorkbench.desktop.dedicatedSearchMatched", {
                      source: effectiveSourceTitle,
                      count: mapped.length,
                      hint: authHint,
                    });
              if (isPostActivateCtx()) {
                const showRightNotice =
                  retireOutcome.ok &&
                  !(effectiveResourceId === "science.usgs.declass.v1" && mapped.length > 0) &&
                  !isSourceSearchOnly(effectiveResourceId);
                setInlineToolResult({ ok: true, message: summaryMsg });
                if (showRightNotice) {
                  setTaskOutcomeNotice({ tone: "neutral", text: summaryMsg });
                } else if (retireOutcome.ok) {
                  setTaskOutcomeNotice(null);
                }
              }
              finishSearchBusy();
              return true;
            }
          } else {
            const errMsg = String(
              res?.error ||
                translate("mapWorkbench.desktop.dedicatedSearchFailed", {
                  source: localizedSourceDisplayName(effectiveResourceId, locale),
                }),
            );
            lastTriggerErrorRef.current = errMsg;
            if (isCurrentSearch() && isCurrentResultContext()) {
              if (!isExplicitDownload) {
                geodataResultVersionRef.current += 1;
                lastCompletedGeodataSearchRef.current = null;
                displayedBatchRef.current = null;
                setNonBatchScenesActive(false);
                checkedScenesRef.current.clear();
                setCheckedSceneIds(new Set());
                setAllMatchingSelected(false);
                setExcludedSceneIds(new Set());
                setSelectedSceneId(null);
                setScenes([]);
                setBatchTotalCount(null);
                setBatchDelivery(null);
                setRowStates(new Map());
              }
              if (isExplicitDownload) {
                setInlineToolResult({ ok: false, message: errMsg });
                setTaskOutcomeNotice({ tone: "danger", text: errMsg });
              } else {
                // Search errors render once in the right-hand results EmptyState card (avoid triple echo).
                const openGeodataErrCode =
                  typeof res?.error_code === "string" && res.error_code.trim()
                    ? res.error_code.trim()
                    : typeof res?.code === "string" &&
                        res.code.trim() &&
                        res.code.trim() !== "V3_OPEN_GEODATA_QUERY_FAILED"
                      ? res.code.trim()
                      : null;
                setInlineToolResult(null);
                setTaskOutcomeNotice(null);
                setSearchError(errMsg, openGeodataErrCode);
              }
            }
            finishSearchBusy();
            return false;
          }
        }

        const sarProfile = sarFilterProfile(activeResourceId);
        if (sarProfile) {
          const sarErrors = validateConditions({
            relativeOrbit,
            path,
            frame,
            relativeOrbitProfile: sarProfile.relativeOrbit
              ? resolveEffectiveNumericBounds(sarProfile.relativeOrbit, platforms)
              : null,
            pathProfile: sarProfile.path
              ? resolveEffectiveNumericBounds(sarProfile.path, platforms)
              : null,
            frameProfile: sarProfile.frame
              ? {
                  ...sarProfile.frame,
                  ...resolveEffectiveNumericBounds(sarProfile.frame, platforms),
                }
              : null,
            startDate,
            endDate,
          });
          if (sarErrors.length > 0) {
            const errMsg = sarErrors.map((e) => e.message).join("；");
            lastTriggerErrorRef.current = errMsg;
            resetStaleBatchForResource(activeResourceId);
            setSearchError(errMsg);
            finishSearchBusy();
            return false;
          }
        }

        const effectiveAoiName = aoiLabel && aoiLabel !== translate("mapWorkbench.desktop.globalView") ? aoiLabel : translate("mapWorkbench.desktop.mapSelectedExtent");
        const searchReq = buildUnifiedSearchRequest({
          resourceId: activeResourceId,
          aoiGeometry: resolvedGeometry,
          aoiName: effectiveAoiName,
          startDate,
          endDate,
          platforms,
          productType,
          polarizations,
          orbitDirection,
          relativeOrbit,
          path,
          frame,
          beamModes,
          lookDirection,
          opticalDraft: opticalDrafts[activeResourceId],
        });

        clearedSourceBatchesRef.current.delete(activeResourceId);
        suppressedAoiOnlyResourcesRef.current.delete(activeResourceId);
        const progress = await searchStart(
          searchReq,
          bypassCache ? { bypassCache: true } : undefined,
        );
        if (syncedAgentWorkbenchBatchRef.current?.resourceId === activeResourceId) {
          syncedAgentWorkbenchBatchRef.current = null;
        }
        if (!isCurrentSearch()) {
          await cancelCatalogSearch(progress.request_id).catch(() => {});
          finishSearchBusy();
          return false;
        }
        searchRequestsRef.current.set(progress.request_id, searchReq);
        setSearchProgress(progress);

        // 统一轮询器驱动检索进度 (250ms，事件驱动)
        activeSearchIdRef.current = progress.request_id;
        pollerRef.current?.startSearch(progress.request_id);
      }
      // 模式 2: DEM 瓦片规划 (A3)
      else if (effectiveScientificMode === "dem") {
        const demAoi = frozenDem?.workingAoi ?? workingAoi;
        if (!demAoi) {
          const errMsg = translate("mapWorkbench.desktop.aoiRequired");
          setSearchError(errMsg);
          setInlineToolResult({ ok: false, message: errMsg });
          finishSearchBusy();
          return false;
        }

        const effectiveDemSource = frozenDem?.demSource ?? demSource;
        const currentDemProvider =
          frozenDem?.demProvider ??
          getActiveDatasetProvider(effectiveDemSource === "COP30" ? "COP30" : effectiveResourceId);
        if (currentDemProvider === "gee") {
          const geeAsset = "COPERNICUS/DEM/GLO30";
          if (!frozenDem) {
            updateWorkbenchToolOptions({ geeAssetId: geeAsset });
          }
          const geeRoute = frozenDem?.geeRouteSql
            ? { ok: true as const, sql: frozenDem.geeRouteSql }
            : await resolveGeeSqlRouteMode(true);
          if (!geeRoute.ok) {
            if (isCurrentSearch() && isCurrentResultContext()) {
              lastTriggerErrorRef.current = geeRoute.error;
              setInlineToolResult({ ok: false, message: geeRoute.error });
              setSearchError(geeRoute.error);
            }
            finishCurrentSearchBusy();
            return false;
          }
          const toolOpts = getWorkbenchToolOptions();
          if (!explicitOverrideOutputDir) {
            const prefillDemDir = resolvePreferredDownloadDir({
              defaultRoot:
                nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                nonTemporaryOutputDir(storageRootPath),
            });
            if (!prefillDemDir) {
              pendingStorageResumeRef.current = { type: "dem_plan", execOpts };
              setStorageRequiredPrompt(true);
              finishSearchBusy();
              return false;
            }
            if (!isRouteCurrentForModal()) {
              finishSearchBusy();
              return false;
            }
            setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
              sourceBatchId: "geodata-direct-dem-gee",
              sourceBatchRevision: 0,
              selectionScope: "exact_item",
              selectedProductIds: [geeAsset],
              frozenResourceId: effectiveResourceId,
              frozenAoiBbox: { ...demAoi },
              frozenAoiGeometry: effectiveWorkingGeometry ? structuredClone(effectiveWorkingGeometry) : bboxToGeoJsonPolygon(demAoi),
              frozenSelectedScenes: [...scenesRef.current],
              acquisition: {
                kind: "generic_sar",
                frozenParameters: {
                  dedicated_geodata: true,
                  dedicated_action: "dem_download",
                  frozen_dem_snapshot: {
                    resourceId: effectiveResourceId,
                    demProvider: "gee",
                    demSource: effectiveDemSource,
                    autoConvertEllipsoid: false,
                    workingAoi: { ...demAoi },
                    endDate: effectiveEndDate || "",
                    geeRouteSql: geeRoute.sql,
                  } satisfies FrozenDemSnapshot,
                  dem_provider: "gee",
                  dataset_label: "GEE 高程切片 (COPERNICUS/DEM/GLO30)",
                  resource_id: effectiveResourceId,
                  estimated_total_bytes: 0,
                },
              },
              destinationPrefill: prefillDemDir,
              layout: "direct",
              taskPolicy: sarDownloadPolicy?.mode || "default",
              concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            }));
            finishSearchBusy();
            return true;
          }
          const targetDemDir = explicitOverrideOutputDir;
          const keyword = `${geeAsset}|download`;
          const res: any = await queryOpenGeodata({
            dataset: "gee_catalog",
            bbox: [demAoi.west, demAoi.south, demAoi.east, demAoi.north],
            lat: (demAoi.south + demAoi.north) / 2,
            lng: (demAoi.west + demAoi.east) / 2,
            code: geeAsset,
            keyword,
            output_path: targetDemDir,
            sql: geeRoute.sql,
          });
          if (!isCurrentSearch()) {
            void taskOverviewSource.refreshNow().catch(() => {});
            finishSearchBusy();
            return Boolean(res?.ok) && Boolean(res?.task_recorded === true && typeof res?.task_id === "string" && res.task_id.trim());
          }
          if (res && res.ok) {
            void taskOverviewSource.refreshNow().catch(() => {});
            const activeCtx = isCurrentSearch() && isCurrentResultContext();
            const mapped = mapOpenGeodataResponseToScenes("dem.cop30.v1", res, demAoi, effectiveEndDate || "");
            const savedPath = String(
              res.downloaded_file || res.downloaded_path || res.output_path || res.output_dir || "",
            );
            const realTaskId =
              res.task_recorded === true && typeof res.task_id === "string" && res.task_id.trim()
                ? res.task_id.trim()
                : null;
            const taskRecorded = realTaskId !== null;
            if (activeCtx) {
              activateNonBatchSceneList(mapped);
              const nextRows = new Map<string, RowTaskState>();
              if (taskRecorded && savedPath && mapped.length > 0) {
                nextRows.set(mapped[0].scene_id, {
                  item_id: mapped[0].scene_id,
                  task_id: realTaskId,
                  task_status: "completed",
                  item_status: "completed",
                  actions: [],
                });
              }
              setRowStates(nextRows);
            }
            const overlay = extractGeodataRasterOverlayFromResponse(
              res,
              demAoi,
              `GEE 高程 (${geeAsset})`,
            );
            if (overlay && activeCtx) {
              setGeodataRasterOverlay(overlay);
            }
            const okMsg =
              res.already_exists === true || res.task_already_recorded === true
                ? `该高程切片已存在于目标目录 (${targetDemDir})，无需重复下载`
                : `Google Earth Engine (${geeAsset})：高程裁剪已加入下载中心并落盘至 ${savedPath}`;
            if (!taskRecorded) {
              const recordErr = String(res.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
              const warnMsg = translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
                base: okMsg,
                error: recordErr,
              });
              lastTriggerErrorRef.current = warnMsg;
              if (activeCtx) {
                setInlineToolResult({ ok: false, message: warnMsg });
                setTaskOutcomeNotice({ tone: "danger", text: warnMsg });
              }
            } else if (activeCtx) {
              setInlineToolResult({ ok: true, message: okMsg });
              setTaskOutcomeNotice({ tone: "neutral", text: okMsg });
            }
            if (activeCtx) {
              setFailoverBanner(null);
            }
          } else {
            const errMsg = String(res?.error || `GEE 高程提取失败`);
            if (canUpdateActiveView() && isCurrentResultContext()) {
              lastTriggerErrorRef.current = errMsg;
              setInlineToolResult({ ok: false, message: errMsg });
              setSearchError(errMsg);
            }
          }
          finishSearchBusy();
          return Boolean(res?.ok) && Boolean(res?.task_recorded === true && typeof res?.task_id === "string" && res.task_id.trim());
        }

        const toolOpts = getWorkbenchToolOptions();
        let targetDemDir = explicitOverrideOutputDir || resolvePreferredDownloadDir({
          defaultRoot:
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath),
        });
        if (!explicitOverrideOutputDir && !targetDemDir) {
          pendingStorageResumeRef.current = { type: "dem_plan", execOpts };
          setStorageRequiredPrompt(true);
          finishSearchBusy();
          return false;
        }
        const isAlreadyEllipsoidDem =
          effectiveDemSource === "NISAR_DEM" || effectiveDemSource.endsWith("_ELLIPSOIDAL");
        const effectiveAutoConvert = isAlreadyEllipsoidDem
          ? false
          : typeof overrideAutoConvertEllipsoid === "boolean"
            ? overrideAutoConvertEllipsoid
            : frozenDem
              ? frozenDem.autoConvertEllipsoid
              : autoConvertEllipsoid;
        const effectiveExportSarscape =
          typeof overrideExportSarscape === "boolean"
            ? overrideExportSarscape
            : frozenDem && typeof frozenDem.exportSarscape === "boolean"
              ? frozenDem.exportSarscape
              : exportSarscape;
        const effectiveAnyGisWork = effectiveAutoConvert || effectiveExportSarscape;
        const isAntimeridianDem = demAoi.west > demAoi.east;
        if (effectiveAnyGisWork || isAntimeridianDem) {
          const needed = requiredComponentsForDemConversion(
            effectiveAutoConvert ? effectiveDemSource : "WGS84_ELLIPSOID",
          );
          const ready = await ensureRuntimeComponentsReady(
            needed,
            isAntimeridianDem ? "dem_antimeridian" : "dem_download_convert",
            {
              fallbackActionLabel: !isAntimeridianDem
                ? translate("shell.runtimeComponentPrompt.rawOnlyBtn")
                : undefined,
              onFallbackAction: !isAntimeridianDem
                ? () => {
                    if (!isRouteCurrentForModal()) return;
                    setAutoConvertEllipsoid(false);
                    setExportSarscape(false);
                    void handleTriggerSearch({
                      ...(execOpts || {}),
                      overrideAutoConvertEllipsoid: false,
                      overrideExportSarscape: false,
                    });
                  }
                : undefined,
              onInstalledContinue: async () => {
                  if (!isRouteCurrentForModal()) return;
                  await handleTriggerSearch(execOpts);
                },
            },
          );
          if (!ready) {
            finishSearchBusy();
            return false;
          }
        }
        if (frozenDem && explicitOverrideOutputDir) {
          targetDemDir = explicitOverrideOutputDir;
          const planMsg = frozenDem.planMsg || "";
          let startRes = await startDemDownloadBbox(
            demAoi.west,
            demAoi.east,
            demAoi.south,
            demAoi.north,
            targetDemDir,
            effectiveDemSource,
            "auto",
            effectiveAnyGisWork,
            "auto",
            {
              convertToWgs84Ellipsoid: effectiveAutoConvert,
              exportSarscape: effectiveExportSarscape,
            },
          );
          if (!isCurrentSearch()) {
            finishSearchBusy();
            return false;
          }
          if (startRes && !startRes.ok && (startRes as any).code === "DEM_AOI_BBOX_STALE") {
            startRes = await startDemDownload(
              targetDemDir,
              effectiveDemSource,
              "auto",
              effectiveAnyGisWork,
              "auto",
              {
                convertToWgs84Ellipsoid: effectiveAutoConvert,
                exportSarscape: effectiveExportSarscape,
              },
            );
          }
          const activeDemCtx = isCurrentSearch() && isCurrentResultContext();
          if (startRes && startRes.ok) {
            const createdId =
              typeof (startRes as { task_id?: unknown }).task_id === "string"
                ? (startRes as { task_id: string }).task_id.trim()
                : "";
            if (execOpts?.prepId && createdId) {
              markPendingPreparationCreated(execOpts.prepId, createdId);
            }
            const okMsg = demStartResultLine(startRes as Record<string, unknown>, planMsg);
            if (activeDemCtx) {
              setInlineToolResult({ ok: true, message: okMsg });
              setDownloadDrawerOpen(true);
            }
            void taskOverviewSource.refreshNow().catch(() => {});
            finishSearchBusy();
            return true;
          }
          const failMsg = demStartResultLine(startRes as Record<string, unknown>, planMsg);
          lastTriggerErrorRef.current = failMsg;
          if (activeDemCtx) {
            setInlineToolResult({ ok: false, message: failMsg });
          }
          const missing = detectMissingComponentsFromError(startRes, { sourceDatumOrDataset: effectiveDemSource });
          if (missing.length > 0 && activeDemCtx) {
            setRuntimeComponentPrompt({
              open: true,
              missingComponents: missing,
              reason: isAntimeridianDem ? "dem_antimeridian" : "dem_download_convert",
              fallbackActionLabel: !isAntimeridianDem
                ? translate("shell.runtimeComponentPrompt.rawOnlyBtn")
                : undefined,
              onFallbackAction: !isAntimeridianDem
                ? () => {
                    setAutoConvertEllipsoid(false);
                    setExportSarscape(false);
                    void handleTriggerSearch({
                      ...(execOpts || {}),
                      overrideAutoConvertEllipsoid: false,
                      overrideExportSarscape: false,
                    });
                  }
                : undefined,
              onInstalledContinue: async () => {
                await handleTriggerSearch(execOpts);
              },
            });
          }
          finishSearchBusy();
          return false;
        }
        const plan = await planDemDownloadBbox(
          demAoi.west,
          demAoi.east,
          demAoi.south,
          demAoi.north,
          targetDemDir,
          effectiveDemSource,
          "auto",
          {
            convertToWgs84Ellipsoid: effectiveAutoConvert,
            exportSarscape: effectiveExportSarscape,
          },
        );
        if (!isCurrentSearch()) {
          finishSearchBusy();
          return false;
        }
        if (plan && plan.ok) {
          const p = (plan.plan || {}) as Record<string, unknown>;
          const lonSpan = Math.max(1, Math.floor(demAoi.east) - Math.floor(demAoi.west) + 1);
          const latSpan = Math.max(1, Math.floor(demAoi.north) - Math.floor(demAoi.south) + 1);
          const tileCount = typeof p.tile_count === "number" ? p.tile_count : lonSpan * latSpan;
          const planMsg = toolResultLine("dem", { ...(plan as Record<string, unknown>), tile_count: tileCount });
          const resolvedSourceDatum = String(
            p.source_vertical_datum ||
              (effectiveDemSource.startsWith("COP") || effectiveDemSource === "FABDEM"
                ? "EGM2008"
                : effectiveDemSource === "NISAR_DEM" || effectiveDemSource.endsWith("_ELLIPSOIDAL")
                  ? "WGS84_ELLIPSOID"
                  : "EGM96"),
          );
          const resolvedTargetDatum =
            typeof p.target_vertical_datum === "string" && p.target_vertical_datum.trim()
              ? p.target_vertical_datum
              : effectiveAutoConvert
                ? "WGS84_ELLIPSOID"
                : resolvedSourceDatum;
          updateWorkbenchToolOptions({
            lastDemPlanSummary: {
              ok: true,
              dataset: String(p.dataset || effectiveDemSource),
              tileCount,
              sourceDatum: resolvedSourceDatum,
              targetDatum: resolvedTargetDatum,
              convertToWgs84Ellipsoid: effectiveAutoConvert,
              exportSarscape: effectiveExportSarscape,
              plannedOutputs: Array.isArray(p.planned_outputs)
                ? (p.planned_outputs as Array<{ role: string; path: string }>)
                : undefined,
              rawDemPath: String(p.raw_dem_path || ""),
              ellipsoidDemPath: effectiveAutoConvert ? String(p.ellipsoid_dem_path || "") : "",
              sarscapeDemPath: effectiveExportSarscape ? String(p.sarscape_ready_dem_path || "") : "",
              outputDir: targetDemDir,
            },
          });
          setInlineToolResult({ ok: true, message: planMsg });
          if (!explicitOverrideOutputDir) {
            if (!targetDemDir) {
              pendingStorageResumeRef.current = { type: "dem_plan", execOpts };
              setStorageRequiredPrompt(true);
              finishSearchBusy();
              return false;
            }
            if (!isRouteCurrentForModal()) {
              finishSearchBusy();
              return false;
            }
            setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
              sourceBatchId: `geodata-direct-dem-${effectiveDemSource}`,
              sourceBatchRevision: 0,
              selectionScope: "exact_item",
              selectedProductIds: [`dem-${effectiveDemSource}-${tileCount}tiles`],
              frozenResourceId: effectiveResourceId,
              frozenAoiBbox: { ...demAoi },
              frozenAoiGeometry: effectiveWorkingGeometry ? structuredClone(effectiveWorkingGeometry) : bboxToGeoJsonPolygon(demAoi),
              frozenSelectedScenes: [...scenesRef.current],
              acquisition: {
                kind: "generic_sar",
                frozenParameters: {
                  dedicated_geodata: true,
                  dedicated_action: "dem_download",
                  frozen_dem_snapshot: {
                    resourceId: effectiveResourceId,
                    demProvider: "standard",
                    demSource: effectiveDemSource,
                    autoConvertEllipsoid: effectiveAutoConvert,
                    exportSarscape: effectiveExportSarscape,
                    workingAoi: { ...demAoi },
                    endDate: effectiveEndDate || "",
                    planMsg,
                  } satisfies FrozenDemSnapshot,
                  dem_provider: "standard",
                  dem_source: effectiveDemSource,
                  auto_convert_ellipsoid: effectiveAutoConvert,
                  export_sarscape: effectiveExportSarscape,
                  plan_msg: planMsg,
                  dataset_label: translate("mapWorkbench.desktop.demDatasetLabel", {
                    source: effectiveDemSource,
                    count: tileCount,
                  }),
                  resource_id: effectiveResourceId,
                  estimated_total_bytes: 0,
                },
              },
              destinationPrefill: targetDemDir || "",
              layout: "direct",
              taskPolicy: sarDownloadPolicy?.mode || "default",
              concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            }));
            finishSearchBusy();
            return true;
          }
          targetDemDir = explicitOverrideOutputDir;
          if (targetDemDir) {
            let startRes = await startDemDownloadBbox(
              demAoi.west,
              demAoi.east,
              demAoi.south,
              demAoi.north,
              targetDemDir,
              effectiveDemSource,
              "auto",
              effectiveAnyGisWork,
              "auto",
              {
                convertToWgs84Ellipsoid: effectiveAutoConvert,
                exportSarscape: effectiveExportSarscape,
              },
            );
            if (!isCurrentSearch()) {
              finishSearchBusy();
              return false;
            }
            if (startRes && !startRes.ok && (startRes as any).code === "DEM_AOI_BBOX_STALE") {
              startRes = await startDemDownload(
                targetDemDir,
                effectiveDemSource,
                "auto",
                effectiveAnyGisWork,
                "auto",
                {
                  convertToWgs84Ellipsoid: effectiveAutoConvert,
                  exportSarscape: effectiveExportSarscape,
                },
              );
            }
            if (startRes && startRes.ok) {
              const createdId =
                typeof (startRes as { task_id?: unknown }).task_id === "string"
                  ? (startRes as { task_id: string }).task_id.trim()
                  : "";
              if (execOpts?.prepId && createdId) {
                markPendingPreparationCreated(execOpts.prepId, createdId);
              }
              const okMsg = demStartResultLine(startRes as Record<string, unknown>, planMsg);
              setInlineToolResult({ ok: true, message: okMsg });
              void taskOverviewSource.refreshNow().catch(() => {});
              setDownloadDrawerOpen(true);
            } else {
              const failMsg = demStartResultLine(startRes as Record<string, unknown>, planMsg);
              setInlineToolResult({ ok: false, message: failMsg });
              const missing = detectMissingComponentsFromError(startRes, { sourceDatumOrDataset: effectiveDemSource });
              if (missing.length > 0) {
                setRuntimeComponentPrompt({
                  open: true,
                  missingComponents: missing,
                  reason: isAntimeridianDem ? "dem_antimeridian" : "dem_download_convert",
                  fallbackActionLabel: !isAntimeridianDem
                    ? translate("shell.runtimeComponentPrompt.rawOnlyBtn")
                    : undefined,
                  onFallbackAction: !isAntimeridianDem
                    ? () => {
                        if (!isRouteCurrentForModal()) return;
                        setAutoConvertEllipsoid(false);
                        setExportSarscape(false);
                        void handleTriggerSearch({
                          ...(execOpts || {}),
                          overrideAutoConvertEllipsoid: false,
                          overrideExportSarscape: false,
                        });
                      }
                    : undefined,
                  onInstalledContinue: async () => {
                  if (!isRouteCurrentForModal()) return;
                  await handleTriggerSearch(execOpts);
                },
                });
              }
            }
          }
        } else if (plan && !plan.ok) {
          const msg = toolResultLine("dem", plan as Record<string, unknown>);
          setInlineToolResult({ ok: false, message: msg });
          const missing = detectMissingComponentsFromError(plan, { sourceDatumOrDataset: effectiveDemSource });
          if (missing.length > 0) {
            setRuntimeComponentPrompt({
              open: true,
              missingComponents: missing,
              reason: isAntimeridianDem ? "dem_antimeridian" : "dem_download_convert",
              onInstalledContinue: async () => {
                  if (!isRouteCurrentForModal()) return;
                  await handleTriggerSearch(execOpts);
                },
            });
          }
          if ((effectiveDemSource === "COP30" || effectiveResourceId === "dem.cop30.v1") && isUpstreamDemError(plan)) {
            setFailoverBanner({
              datasetKey: "COP30",
              message: "AWS Open Data 当前检索受阻，可点击切换至备用数据源通道（OpenTopography / GEE）重新检索。",
              options: [
                { provider: "opentopography", label: "切换至 OpenTopography" },
                { provider: "gee", label: "切换至 GEE" },
              ],
            });
          }
        }
        finishSearchBusy();
      }
      // 模式 3: 精密轨道匹配 (A3)
      else if (effectiveScientificMode === "orbit") {
        if (frozenOrbit && explicitOverrideOutputDir) {
          const targetOrbitDir = explicitOverrideOutputDir;
          const targetScenes = frozenOrbit.targetScenes;
          if (targetOrbitDir && targetScenes.length > 0) {
            const startRes = await startOrbitDownloadSnapshot(
              targetOrbitDir,
              targetScenes,
              targetScenes.map((s) => s.scene_id),
              sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            );
            const activeOrbitCtx = canUpdateActiveView() && isCurrentResultContext();
            if (startRes && startRes.ok) {
              const createdId =
                typeof (startRes as { task_id?: unknown }).task_id === "string"
                  ? (startRes as { task_id: string }).task_id.trim()
                  : "";
              if (execOpts?.prepId && createdId) {
                markPendingPreparationCreated(execOpts.prepId, createdId);
              }
              const okMsg = orbitDownloadResultLine(startRes as Record<string, unknown>, targetScenes.length);
              if (activeOrbitCtx) {
                setInlineToolResult({ ok: true, message: okMsg });
                setDownloadDrawerOpen(true);
              }
              void taskOverviewSource.refreshNow().catch(() => {});
              finishSearchBusy();
              return true;
            }
            const failMsg = orbitDownloadResultLine((startRes ?? {}) as Record<string, unknown>, targetScenes.length);
            if (activeOrbitCtx) {
              lastTriggerErrorRef.current = failMsg;
              setInlineToolResult({ ok: false, message: failMsg });
            }
            finishSearchBusy();
            return false;
          }
        }
        if (orbitSourceType === "current") {
          const targetScenes = checkedScenes.length > 0 ? checkedScenes : scenes;
          if (targetScenes.length === 0) {
            const errMsg = translate("mapWorkbench.desktop.noScenesForOrbit");
            setInlineToolResult({ ok: false, message: errMsg });
            finishSearchBusy();
            return;
          }
          if (!explicitOverrideOutputDir) {
            const prefillOrbitDir = resolvePreferredDownloadDir({
              defaultRoot:
                nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                nonTemporaryOutputDir(storageRootPath),
            });
            if (!prefillOrbitDir) {
              pendingStorageResumeRef.current = { type: "dem_plan", execOpts };
              setStorageRequiredPrompt(true);
              finishCurrentSearchBusy();
              return false;
            }
            if (!isRouteCurrentForModal()) {
              finishSearchBusy();
              return false;
            }
            setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
              sourceBatchId: "geodata-direct-orbit-mode",
              sourceBatchRevision: 0,
              selectionScope: targetScenes.length > 1 ? "checked" : "exact_item",
              selectedProductIds: targetScenes.map((s) => s.scene_id),
              frozenResourceId: effectiveResourceId,
              frozenAoiBbox: effectiveWorkingAoi ? { ...effectiveWorkingAoi } : null,
              frozenAoiGeometry: effectiveWorkingGeometry ? structuredClone(effectiveWorkingGeometry) : null,
              frozenSelectedScenes: [...targetScenes],
              acquisition: {
                kind: "generic_sar",
                frozenParameters: {
                  dedicated_geodata: true,
                  dedicated_action: "orbit_download",
                  frozen_orbit_snapshot: {
                    resourceId: effectiveResourceId,
                    originMode: "orbit",
                    targetScenes,
                  } satisfies FrozenOrbitSnapshot,
                  dataset_label: "Sentinel-1 精密轨道 (POEORB)",
                  resource_id: effectiveResourceId,
                  estimated_total_bytes: 0,
                },
              },
              destinationPrefill: prefillOrbitDir,
              layout: "direct",
              taskPolicy: sarDownloadPolicy?.mode || "default",
              concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
            }));
            finishCurrentSearchBusy();
            return true;
          }
          const targetOrbitDir = explicitOverrideOutputDir;
          if (targetOrbitDir) {
            const startRes = await startOrbitDownloadSnapshot(
              targetOrbitDir,
              targetScenes,
              targetScenes.map((s) => s.scene_id),
              sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks
            );
            if (startRes && startRes.ok) {
              await taskOverviewSource.refreshNow().catch(() => {});
            }
            if (!canUpdateActiveView()) {
              finishCurrentSearchBusy();
              return Boolean(startRes?.ok);
            }
            if (startRes && startRes.ok) {
              const createdId =
                typeof (startRes as { task_id?: unknown }).task_id === "string"
                  ? (startRes as { task_id: string }).task_id.trim()
                  : "";
              if (execOpts?.prepId && createdId) {
                markPendingPreparationCreated(execOpts.prepId, createdId);
              }
              const okMsg = orbitDownloadResultLine(startRes as Record<string, unknown>, targetScenes.length);
              setInlineToolResult({ ok: true, message: okMsg });
              setDownloadDrawerOpen(true);
            } else {
              const failMsg = orbitDownloadResultLine(startRes as Record<string, unknown>, targetScenes.length);
              setInlineToolResult({ ok: false, message: failMsg });
            }
          }
        } else {
          if (!localSlcPath) {
            const errMsg = translate("mapWorkbench.desktop.chooseLocalSlcRequired");
            setSearchError(errMsg);
            setInlineToolResult({ ok: false, message: errMsg });
            finishCurrentSearchBusy();
            return;
          }
          const scanRes = (await queryOpenGeodata({
            dataset: "scan_local_slc_dates",
            code: localSlcPath,
          })) as {
            ok?: boolean;
            source_kind?: string;
            s1_scenes?: string[];
            error?: string;
          } | null;
          if (!isCurrentSearch()) return false;
          if (!scanRes || !scanRes.ok) {
            const errMsg = scanRes?.error || "未能扫描本地 SLC 目录或 ASF 脚本中的 Sentinel-1 影像。";
            setSearchError(errMsg);
            setInlineToolResult({ ok: false, message: errMsg });
            finishCurrentSearchBusy();
            return;
          }
          const scannedScenes = buildLocalSlcCandidateScenes(scanRes.s1_scenes ?? []);
          if (scannedScenes.length === 0) {
            const errMsg = "未在所选目录或脚本中识别出 Sentinel-1 (S1A/S1B/S1C/S1D) 影像名称。";
            setSearchError(errMsg);
            setInlineToolResult({ ok: false, message: errMsg });
            finishCurrentSearchBusy();
            return;
          }
          const toolOpts = getWorkbenchToolOptions();
          const matchDir =
            scanRes.source_kind === "script_or_manifest"
              ? nonTemporaryOutputDir(toolOpts.orbitOutputDir) ||
                parentDirFromPath(localSlcPath) ||
                nonTemporaryOutputDir(storageRootPath) ||
                ""
              : localSlcPath;
          const res = matchDir
            ? await matchOrbitsDirectory(matchDir, scannedScenes.slice(0, 100))
            : ({ ok: false, error: "请选择有效的本地轨道目录" } as const);
          if (!isCurrentSearch()) return false;
          if (res && res.ok) {
            const report = res.report as { matched?: number; unmatched?: number; results?: Array<{ scene_id?: string; matched?: boolean }> } | undefined;
            let msg = toolResultLine("orbit", res as Record<string, unknown>);
            if (report && typeof report.unmatched === "number" && report.unmatched > 0) {
              const missingIds = Array.isArray(report.results)
                ? report.results.filter((r) => r && r.matched === false && r.scene_id).map((r) => String(r.scene_id))
                : scannedScenes.map((s) => s.scene_id);
              const targetDownloadDir = nonTemporaryOutputDir(toolOpts.orbitOutputDir) || matchDir;
              if (targetDownloadDir && missingIds.length > 0 && workingGeometry && workingAoi) {
                const startRes = await startOrbitDownloadSnapshot(
                  targetDownloadDir,
                  scannedScenes,
                  missingIds.slice(0, 100),
                  sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
                );
                if (!canUpdateActiveView()) {
                  finishCurrentSearchBusy();
                  return Boolean(startRes?.ok);
                }
                if (startRes && startRes.ok) {
                  msg = `本地已匹配 ${report.matched ?? 0} 景，已为缺失的 ${missingIds.length} 景创建精密轨道下载任务。`;
                  void taskOverviewSource.refreshNow().catch(() => {});
                } else {
                  msg = `本地已匹配 ${report.matched ?? 0} 景，尚缺 ${report.unmatched} 景精密轨道。`;
                }
              } else {
                msg = `本地已匹配 ${report.matched ?? 0} 景，尚缺 ${report.unmatched} 景精密轨道。`;
              }
            }
            setInlineToolResult({ ok: true, message: msg });
            setDownloadDrawerOpen(true);
          } else if (res && !res.ok) {
            const msg = toolResultLine("orbit", res as Record<string, unknown>);
            setInlineToolResult({ ok: false, message: msg });
          }
        }
        finishSearchBusy();
      }
      // 模式 4: 本地 DEM 基准转换 (A3)
      else if (effectiveScientificMode === "convert") {
        if (!localDemPath) {
          const errMsg = translate("mapWorkbench.desktop.chooseLocalDemRequired");
          setSearchError(errMsg);
          setInlineToolResult({ ok: false, message: errMsg });
          finishCurrentSearchBusy();
          return;
        }
        const toolOpts = getWorkbenchToolOptions();
        const resolvedDatum = resolveEffectiveDemSourceDatum(localDemPath, toolOpts.convertSourceDatum);
        const needed = requiredComponentsForDemConversion(resolvedDatum.datum);
        const ready = await ensureRuntimeComponentsReady(needed, "local_dem_convert", {
          onInstalledContinue: async () => {
                  await handleTriggerSearch(execOpts);
                },
        });
        if (!ready) {
          finishSearchBusy();
          return false;
        }
        const effectiveOut =
          toolOpts.convertOutputDir.trim() ||
          parentDirFromPath(localDemPath) ||
          storageRootPath.trim();
        const res = await runLocalDemConversion(
          localDemPath,
          effectiveOut,
          resolvedDatum.datum,
          toolOpts.convertOutputMode
        );
        if (!canUpdateActiveView()) {
          finishCurrentSearchBusy();
          return Boolean(res?.ok);
        }
        if (res && res.ok) {
          const primaryOutput =
            (toolOpts.convertOutputMode === "ellipsoid"
              ? res.ellipsoid_dem_path
              : res.sarscape_ready_dem_path) ||
            res.ellipsoid_dem_path ||
            effectiveOut;
          updateWorkbenchToolOptions({
            lastConvertSummary: {
              ok: true,
              completed: true,
              sourceDatum: resolvedDatum.datum,
              targetDatum: "WGS84_ELLIPSOID",
              geoidModel:
                resolvedDatum.datum === "EGM96"
                  ? "EGM96"
                  : resolvedDatum.datum === "EGM2008"
                  ? "EGM2008"
                  : null,
              requiresConversion: resolvedDatum.datum !== "WGS84_ELLIPSOID",
              message: translate("mapWorkbench.desktop.demConvertSuccess"),
              rawDemPath: String(res.raw_dem_path || localDemPath),
              ellipsoidDemPath: String(res.ellipsoid_dem_path || ""),
              sarscapeDemPath:
                toolOpts.convertOutputMode === "ellipsoid"
                  ? ""
                  : String(res.sarscape_ready_dem_path || ""),
              outputDir: effectiveOut || parentDirFromPath(String(primaryOutput || localDemPath)),
            },
          });
          const msg = toolResultLine("convert", {
            ...(res as Record<string, unknown>),
            output_path: primaryOutput,
          });
          setInlineToolResult({ ok: true, message: msg });
        } else if (res && !res.ok) {
          const msg = toolResultLine("convert", res as Record<string, unknown>);
          setInlineToolResult({ ok: false, message: msg });
          const missing = detectMissingComponentsFromError(res, { sourceDatumOrDataset: resolvedDatum.datum });
          if (missing.length > 0) {
            setRuntimeComponentPrompt({
              open: true,
              missingComponents: missing,
              reason: "local_dem_convert",
              onInstalledContinue: async () => {
                  await handleTriggerSearch(execOpts);
                },
            });
          }
        }
        finishSearchBusy();
      }
    } catch (err: any) {
      const errorObj = err?.error || err;
      const codeStr = errorObj?.code;
      const code = codeStr ? `[${codeStr}] ` : "";
      const isOpenGeodataFailure = codeStr === "V3_OPEN_GEODATA_QUERY_FAILED";
      const formattedGeodataMsg = isOpenGeodataFailure
        ? formatBridgeErrorValue(errorObj)
        : "";
      const msg = isOpenGeodataFailure
        ? formattedGeodataMsg
        : preferCodeExplanation(errorObj?.message_zh, codeStr) || errorObj?.message || translate("mapWorkbench.desktop.searchServiceFailed");
      const fullErrorText = isOpenGeodataFailure ? msg : `${code}${msg}`;
      lastTriggerErrorRef.current = fullErrorText;
      if (!canUpdateActiveView() || !isCurrentResultContext()) {
        finishCurrentSearchBusy();
        return false;
      }
      const isOpticalFailover =
        activeResourceId === "science.sentinel-2.l2a.v1" ||
        activeResourceId === "science.sentinel-2.l1c.v1" ||
        activeResourceId === "science.landsat.c2-l2.v1";
      if (isOpticalFailover && trySilentOpticalFallback(activeResourceId)) {
        // 静默切换备用光学数据源并重试
      } else {
        if (scientificMode === "sar") {
          resetStaleBatchForResource(activeResourceId);
        }
        setSearchError(fullErrorText);
        if (scientificMode === "dem" || scientificMode === "convert") {
          const missing = detectMissingComponentsFromError(err, {
            sourceDatumOrDataset:
              scientificMode === "dem"
                ? demSource
                : resolveEffectiveDemSourceDatum(localDemPath, getWorkbenchToolOptions().convertSourceDatum).datum,
          });
          if (missing.length > 0) {
            setRuntimeComponentPrompt({
              open: true,
              missingComponents: missing,
              reason:
                scientificMode === "convert"
                  ? "local_dem_convert"
                  : workingAoi && workingAoi.west > workingAoi.east
                    ? "dem_antimeridian"
                    : "dem_download_convert",
              onInstalledContinue: async () => {
                await handleTriggerSearch(execOpts);
              },
            });
          }
        }
      }
      if (scientificMode !== "sar") {
        const toolMsg = toolResultLine(scientificMode as any, { ok: false, error: err });
        setInlineToolResult({ ok: false, message: toolMsg });
        if (scientificMode === "dem" && (demSource === "COP30" || activeResourceId === "dem.cop30.v1") && isUpstreamDemError(err)) {
          setFailoverBanner({
            datasetKey: "COP30",
            message: "AWS Open Data 当前检索受阻，可点击切换至备用数据源通道（OpenTopography / GEE）重新检索。",
            options: [
              { provider: "opentopography", label: "切换至 OpenTopography" },
              { provider: "gee", label: "切换至 GEE" },
            ],
          });
        }
      }
      finishCurrentSearchBusy();
    }
  }, [
    scientificMode,
    activeResourceId,
    workingAoi,
    workingGeometry,
    startDate,
    endDate,
    platforms,
    productType,
    polarizations,
    orbitDirection,
    relativeOrbit,
    path,
    frame,
    beamModes,
    lookDirection,
    opticalDrafts,
    demSource,
    autoConvertEllipsoid,
    exportSarscape,
    orbitSourceType,
    localSlcPath,
    localDemPath,
    scenes,
    aoiLabel,
    sarDownloadPolicy,
    storageRootPath,
    rowStates,
    taskOverviewSource,
    trySilentOpticalFallback,
    checkedScenes,
    batchFor,
    locale,
    translate,
    ensureRuntimeComponentsReady,
  ]);
  triggerSearchRef.current = handleTriggerSearch;

  const handleFailoverSwitch = useCallback((targetProvider: string) => {
    const effectiveMultiId =
      scientificMode === "dem"
        ? (demSource === "COP30" ? "COP30" : activeResourceId)
        : activeResourceId;
    setActiveDatasetProvider(effectiveMultiId, targetProvider);
    setFailoverBanner(null);
    setSearchError(null);
    window.setTimeout(() => {
      void handleTriggerSearch();
    }, 50);
  }, [scientificMode, demSource, activeResourceId, handleTriggerSearch]);

  // 规则 3：行级任务操作与状态受控于 RowTaskState；建任务立即返回 TaskRef，不阻塞界面
  // 打开任务的保存目录：经任务保存目录命令（application_open_download_task_output），失败抛给调用方显示中文原因。
  // 审计 P0：演示数据绝不触达本机文件系统。
  const handleOpenTaskOutput = useCallback(async (ref: TaskOutputRef) => {
    if (isFixtureBackend() || !isTauriDesktopHost()) return;
    const result = await openApplicationTaskOutput({
      task_id: ref.task_id,
      expected_revision: ref.revision,
    });
    if (!result.ok) throw result;
  }, []);

  const findAgentBatchEntry = useCallback(
    (targetBatchId: string | null | undefined): AgentSessionBatchEntry | null => {
      if (!targetBatchId) return null;
      const ws = peekAgentSessionWorkspaceState(activeAgentSessionIdRef.current);
      if (!ws) return null;
      const inList = ws.batches?.find((b) => b.batchId === targetBatchId) ?? null;
      if (inList) return inList;
      if (ws.batchId === targetBatchId) {
        return {
          batchId: ws.batchId,
          resourceId: ws.resourceId,
          revision: 0,
          scenes: ws.scenes ?? [],
          rowStates: ws.rowStates ?? new Map<string, RowTaskState>(),
          totalCount: ws.batchTotalCount ?? (ws.scenes?.length ?? 0),
          updatedAtMs: 0,
        };
      }
      return null;
    },
    []
  );

  const buildOpticalDownloadDraft = useCallback(
    async ({
      resourceId,
      batchId,
      revision,
      selectionScope,
      selectedProductIds,
      outputRoot,
      concurrency,
      layout,
      targetScenes,
      selectedProductCount,
      excludedProductIds,
      allMatchPreview,
      aoiBboxOverride,
      aoiGeometryOverride,
      prefillOpticalDelivery,
    }: {
      resourceId: string;
      batchId: string;
      revision: number;
      selectionScope: "checked" | "exact_item" | "all_matching";
      selectedProductIds: string[];
      outputRoot: string;
      concurrency: number;
      layout: DownloadAcquisitionDraft["layout"];
      targetScenes: readonly SceneRow[];
      selectedProductCount?: number;
      excludedProductIds?: string[];
      allMatchPreview?: Parameters<typeof createDownloadAcquisitionDraft>[0]["allMatchPreview"];
      aoiBboxOverride?: Bbox | null;
      aoiGeometryOverride?: Record<string, unknown> | null;
      prefillOpticalDelivery?: OpticalConfirmationDelivery;
    }): Promise<DownloadAcquisitionDraft> => {
      const frozenAoiBbox =
        aoiBboxOverride !== undefined
          ? aoiBboxOverride
          : workingAoi;
      const frozenAoiGeometry =
        aoiGeometryOverride !== undefined
          ? aoiGeometryOverride
          : workingGeometry;
      if (resourceId === "science.hls.l30.v2" || resourceId === "science.hls.s30.v2") {
        const isS30 = resourceId === "science.hls.s30.v2";
        const hlsProduct: "L30" | "S30" = isS30 ? "S30" : "L30";
        const allBands = isS30 ? [...HLS_S30_SUPPORTED_BANDS] : [...HLS_L30_SUPPORTED_BANDS];
        const matchedHlsPrefill = prefillOpticalDelivery?.kind === "hls" ? prefillOpticalDelivery : undefined;
        const normalizedPrefillBands = matchedHlsPrefill
          ? normalizeHlsBandKeys(hlsProduct, matchedHlsPrefill.bandKeys)
          : [];
        const selectedBandKeys = normalizedPrefillBands.length > 0 ? normalizedPrefillBands : allBands;
        const sameAsAllBands =
          selectedBandKeys.length === allBands.length &&
          allBands.every((key) => selectedBandKeys.includes(key));
        const prefillPreset = matchedHlsPrefill?.bandPreset;
        const bandPreset: HlsBandPreset =
          normalizedPrefillBands.length > 0 &&
          typeof prefillPreset === "string" &&
          ["true_color", "false_color", "swir", "all_bands", "custom"].includes(prefillPreset)
            ? (prefillPreset as HlsBandPreset)
            : normalizedPrefillBands.length > 0 && !sameAsAllBands
              ? "custom"
              : "all_bands";
        return createDownloadAcquisitionDraft({
          sourceBatchId: batchId,
          sourceBatchRevision: revision,
          selectionScope,
          selectedProductIds,
          frozenResourceId: resourceId,
          frozenAoiBbox: frozenAoiBbox ? { ...frozenAoiBbox } : null,
          frozenAoiGeometry: frozenAoiGeometry ? structuredClone(frozenAoiGeometry) : null,
          frozenSelectedScenes: [...targetScenes],
          ...(selectedProductCount !== undefined ? { selectedProductCount } : {}),
          ...(excludedProductIds ? { excludedProductIds } : {}),
          ...(allMatchPreview ? { allMatchPreview } : {}),
          acquisition: {
            kind: "hls",
            frozenParameters: {
              hls_product: hlsProduct,
              band_preset: bandPreset,
              selected_band_keys: selectedBandKeys,
            },
          },
          destinationPrefill: outputRoot,
          layout: "direct",
          taskPolicy: sarDownloadPolicy?.mode || "default",
          concurrency,
        });
      }
      const isL1c = resourceId === "science.sentinel-2.l1c.v1";
      const cdseAvailable = await resolveCdseSafeAvailability();
      const hasExplicitEarthSearchScene = targetScenes.some(
        (s) =>
          typeof s.provider === "string"
          && s.provider.includes("element84.earth-search"),
      );
      const hasExplicitMpcScene = targetScenes.some(
        (s) =>
          typeof s.provider === "string"
          && (s.provider.includes("microsoft.planetary-computer")
            || s.provider === "mpc"
            || s.provider.includes("element84.earth-search")),
      );
      const hasExplicitNonMpcScene = targetScenes.some(
        (s) =>
          typeof s.provider === "string"
          && s.provider.trim().length > 0
          && !s.provider.includes("microsoft.planetary-computer")
          && !s.provider.includes("element84.earth-search")
          && s.provider !== "mpc",
      );
      const isMpcProvider =
        !isL1c
        && (hasExplicitMpcScene
          || (!hasExplicitNonMpcScene && getActiveDatasetProvider("science.sentinel-2.l2a.v1") === "mpc"));
      const safeArchiveAvailable = cdseAvailable && !hasExplicitEarthSearchScene;
      const defaultDeliveryForm =
        safeArchiveAvailable && !isMpcProvider && !isL1c ? "safe_archive" : "analysis_bands";
      const expectedS2Kind = isL1c ? "sentinel2_l1c" : "sentinel2_l2a";
      const matchedS2Prefill = prefillOpticalDelivery?.kind === expectedS2Kind ? prefillOpticalDelivery : undefined;
      const resolvedDeliveryForm = matchedS2Prefill
        ? (matchedS2Prefill.deliveryForm === "safe_archive" && safeArchiveAvailable && !isL1c
            ? "safe_archive"
            : "analysis_bands")
        : defaultDeliveryForm;
      const allBands = isL1c
        ? SENTINEL2_L1C_BANDS.map((b) => b.key)
        : SENTINEL2_REFLECTANCE_BANDS.map((b) => b.key);
      const normalizedPrefillBands = matchedS2Prefill
        ? (isL1c
            ? normalizeSentinel2L1cBandKeys(matchedS2Prefill.bandKeys)
            : normalizeSentinel2BandKeys(matchedS2Prefill.bandKeys))
        : [];
      const selectedBandKeys = normalizedPrefillBands.length > 0 ? normalizedPrefillBands : allBands;
      const sameAsAllBands =
        selectedBandKeys.length === allBands.length &&
        allBands.every((key) => selectedBandKeys.includes(key));
      const prefillPreset = matchedS2Prefill?.bandPreset;
      const bandPreset: Sentinel2BandPreset =
        normalizedPrefillBands.length > 0 &&
        typeof prefillPreset === "string" &&
        ["true_color", "vegetation", "all_10m", "all_reflectance", "custom"].includes(prefillPreset)
          ? (prefillPreset as Sentinel2BandPreset)
          : normalizedPrefillBands.length > 0 && !sameAsAllBands
            ? "custom"
            : "all_reflectance";
      return createDownloadAcquisitionDraft({
        sourceBatchId: batchId,
        sourceBatchRevision: revision,
        selectionScope,
        selectedProductIds,
        frozenResourceId: resourceId,
        frozenAoiBbox: frozenAoiBbox ? { ...frozenAoiBbox } : null,
        frozenAoiGeometry: frozenAoiGeometry ? structuredClone(frozenAoiGeometry) : null,
        frozenSelectedScenes: [...targetScenes],
        ...(selectedProductCount !== undefined ? { selectedProductCount } : {}),
        ...(excludedProductIds ? { excludedProductIds } : {}),
        ...(allMatchPreview ? { allMatchPreview } : {}),
        acquisition: {
          kind: "sentinel2",
          frozenParameters: {
            product_level: isL1c ? "l1c" : "l2a",
            delivery_form: resolvedDeliveryForm,
            safe_archive_available: safeArchiveAvailable,
            analysis_bands_available: true,
            band_preset: bandPreset,
            selected_band_keys: selectedBandKeys,
          },
        },
        destinationPrefill: outputRoot,
        layout: resolvedDeliveryForm === "safe_archive" ? layout : "direct",
        taskPolicy: sarDownloadPolicy?.mode || "default",
        concurrency,
      });
    },
    [sarDownloadPolicy?.mode],
  );

  const runCompanionCop30DemWithPrompt = useCallback(
    async (
      bbox: Bbox,
      outputDir: string,
      onPostCreated?: () => void | Promise<void>,
      demOptions?: {
        convertToWgs84Ellipsoid?: boolean;
        exportSarscape?: boolean;
        allowExplicitBboxOverride?: boolean;
      },
    ): Promise<{ ok: boolean; prompted?: boolean; error?: string }> => {
      const wantWgs84 = demOptions?.convertToWgs84Ellipsoid ?? true;
      const wantSarscape = demOptions?.exportSarscape ?? true;
      const allowExplicitBboxOverride = demOptions?.allowExplicitBboxOverride === true;
      const handleCop30Outcome = async (res: {
        ok: boolean;
        prompted?: boolean;
        error?: string;
      }) => {
        if (res.ok) {
          await taskOverviewSource.refreshNow().catch(() => {});
          await onPostCreated?.();
        } else if (!res.prompted) {
          setTaskOutcomeNotice({
            tone: "danger",
            text: res.error || "创建伴随参考 DEM 失败",
          });
        }
      };

      const promptForMissing = (
        missing: RequiredRuntimeComponentId[],
        startCop30Fn: (opts: { convertToWgs84Ellipsoid: boolean; exportSarscape: boolean }) => Promise<{ ok: boolean; prompted?: boolean; error?: string }>,
      ) => {
        setRuntimeComponentPrompt({
          open: true,
          missingComponents: missing,
          reason: "dem_download_convert",
          fallbackActionLabel: translate("shell.runtimeComponentPrompt.rawOnlyBtn"),
          onFallbackAction: () => {
            void startCop30Fn({ convertToWgs84Ellipsoid: false, exportSarscape: false }).then(handleCop30Outcome);
          },
          onInstalledContinue: async () => {
            const res = await startCop30Fn({ convertToWgs84Ellipsoid: wantWgs84, exportSarscape: wantSarscape });
            await handleCop30Outcome(res);
          },
        });
      };

      const startCop30 = async (
        opts: { convertToWgs84Ellipsoid: boolean; exportSarscape: boolean },
      ): Promise<{ ok: boolean; prompted?: boolean; error?: string }> => {
        try {
          const res = await startCompanionDemForExplicitBbox(
            bbox,
            outputDir,
            { ...opts, ...(allowExplicitBboxOverride ? { allowExplicitBboxOverride: true } : {}) },
            startDemDownloadBbox,
          );
          if (res && res.ok) {
            return { ok: true };
          }
          if (res && res.code === "DEM_AOI_BBOX_STALE") {
            return { ok: false, error: res.error ?? undefined };
          }
          const missing = detectMissingComponentsFromError(res, { sourceDatumOrDataset: "COP30" });
          if (missing.length > 0) {
            promptForMissing(missing, startCop30);
            return { ok: false, prompted: true, error: (res as any)?.error };
          }
          return { ok: false, error: (res as any)?.error || "创建失败" };
        } catch (err) {
          const missing = detectMissingComponentsFromError(err, { sourceDatumOrDataset: "COP30" });
          if (missing.length > 0) {
            promptForMissing(missing, startCop30);
            return { ok: false, prompted: true, error: err instanceof Error ? err.message : String(err) };
          }
          return { ok: false, error: err instanceof Error ? err.message : String(err) };
        }
      };

      if (wantWgs84 || wantSarscape) {
        const needed = requiredComponentsForDemConversion(
          wantWgs84 ? "COP30" : "WGS84_ELLIPSOID",
        );
        const ready = await ensureRuntimeComponentsReady(
          needed,
          "dem_download_convert",
          {
            fallbackActionLabel: translate("shell.runtimeComponentPrompt.rawOnlyBtn"),
            onFallbackAction: () => {
              void startCop30({ convertToWgs84Ellipsoid: false, exportSarscape: false }).then(handleCop30Outcome);
            },
            onInstalledContinue: async () => {
              const res = await startCop30({ convertToWgs84Ellipsoid: wantWgs84, exportSarscape: wantSarscape });
              await handleCop30Outcome(res);
            },
          },
        );
        if (!ready) return { ok: false, prompted: true };
      }
      return startCop30({ convertToWgs84Ellipsoid: wantWgs84, exportSarscape: wantSarscape });
    },
    [ensureRuntimeComponentsReady, taskOverviewSource, translate],
  );

  const executeDownloadTask = useCallback(async ({
    batchId,
    revision,
    itemIds,
    outputRoot,
    concurrency,
    layout,
    includePreciseOrbit,
    includeDem,
    demConvertToWgs84Ellipsoid,
    demExportSarscape,
    demExtentMode,
    demTargetAoi,
    demScenesSnapshot,
    includeGacos,
    gacosExtentMode,
    gacosScenesSnapshot,
    gacosStudyAreaName,
    gacosStudyAreaGeometry,
    gacosStudyAreaBbox,
    scope,
    allMatchPredicate,
    allMatchCompanionUnionBbox,
    excludedItemIds,
    selectionDigest,
    admissibleCount,
    overrideResourceId,
    opticalDelivery,
    reacquireRequested,
    reconstructSafe,
    groupByTrackSubdir,
    extraS1EsdBursts,
    preparationId,
    managedByConfirmation,
  }: {
    batchId: string;
    revision: number;
    itemIds: string[];
    outputRoot: string;
    concurrency: number;
    layout: DownloadAcquisitionDraft["layout"];
    includePreciseOrbit?: boolean;
    includeDem?: boolean;
    demConvertToWgs84Ellipsoid?: boolean;
    demExportSarscape?: boolean;
    demExtentMode?: CompanionState["extentMode"];
    demTargetAoi?: Bbox | null;
    demScenesSnapshot?: SceneRow[];
    includeGacos?: boolean;
    gacosExtentMode?: CompanionState["extentMode"];
    gacosScenesSnapshot?: SceneRow[];
    gacosStudyAreaName?: string;
    gacosStudyAreaGeometry?: Record<string, unknown> | null;
    gacosStudyAreaBbox?: Bbox | null;
    scope: "row" | "checked" | "all_matching";
    allMatchPredicate?: import("@/shell/api/types").BatchSelectionPredicate | null;
    allMatchCompanionUnionBbox?: readonly [number, number, number, number] | null;
    excludedItemIds?: string[];
    selectionDigest?: string;
    admissibleCount?: number;
    overrideResourceId?: string | null;
    opticalDelivery?: OpticalConfirmationDelivery;
    reacquireRequested?: boolean;
    reconstructSafe?: boolean;
    groupByTrackSubdir?: boolean;
    extraS1EsdBursts?: readonly import("@/shell/api/types").ExtraS1EsdBurstInput[];
    preparationId?: string;
    managedByConfirmation?: boolean;
  }) => {
    const generation = sourceSwitchGenerationRef.current;
    const originAgentSessionId =
      effectivePageRouteRef.current === "agent" ? activeAgentSessionIdRef.current : null;
    const agentBatchEntry = originAgentSessionId ? findAgentBatchEntry(batchId) : null;
    const isCurrentRequest = () => {
      if (originAgentSessionId) {
        return activeAgentSessionIdRef.current === originAgentSessionId;
      }
      const current = batchFor(activeResourceIdRef.current);
      return generation === sourceSwitchGenerationRef.current && displayedBatchRef.current === batchId
        && current?.batch_id === batchId && current.revision === revision;
    };
    const itemId = scope === "row" ? itemIds[0] : null;
    const currentResourceId =
      overrideResourceId ?? agentBatchEntry?.resourceId ?? activeResourceIdRef.current;
    // Freeze ALL companion inputs synchronously before any await so switching
    // source/scenes/AOI/extent mode mid-flight (or retrying later) always uses
    // the exact inputs confirmed by the user.
    const liveKnownScenes = [
      ...scenesRef.current,
      ...Array.from(checkedScenesRef.current.values()),
    ];
    const effectiveDemExtentMode = demExtentMode ?? companionStateRef.current.extentMode;
    const effectiveDemTargetAoi =
      demTargetAoi !== undefined
        ? (demTargetAoi ? { ...demTargetAoi } : null)
        : (workingAoi ? { ...workingAoi } : null);
    const effectiveDemScenes = demScenesSnapshot ? [...demScenesSnapshot] : liveKnownScenes;
    const effectiveDemWgs84 =
      demConvertToWgs84Ellipsoid ??
      companionStateRef.current.demConvertToWgs84Ellipsoid ??
      true;
    const effectiveDemSarscape =
      demExportSarscape ??
      companionStateRef.current.demExportSarscape ??
      true;
    const effectiveGacosExtentMode = gacosExtentMode ?? companionStateRef.current.extentMode;
    const effectiveGacosScenes = gacosScenesSnapshot ? [...gacosScenesSnapshot] : liveKnownScenes;
    const effectiveGacosStudyAreaName =
      gacosStudyAreaName !== undefined ? gacosStudyAreaName : aoiLabel;
    const effectiveGacosStudyAreaGeometry =
      gacosStudyAreaGeometry !== undefined
        ? (gacosStudyAreaGeometry ? structuredClone(gacosStudyAreaGeometry) : null)
        : (workingGeometry ? structuredClone(workingGeometry) : null);
    const effectiveGacosStudyAreaBbox =
      gacosStudyAreaBbox !== undefined
        ? (gacosStudyAreaBbox ? { ...gacosStudyAreaBbox } : null)
        : (workingAoi ? { ...workingAoi } : null);
    const isHlsResource =
      currentResourceId === "science.hls.l30.v2" || currentResourceId === "science.hls.s30.v2";
    const isSentinel2L1c = currentResourceId === "science.sentinel-2.l1c.v1";
    const isSentinel2L2a = currentResourceId === "science.sentinel-2.l2a.v1";
    const agentWs = originAgentSessionId
      ? peekAgentSessionWorkspaceState(originAgentSessionId)
      : null;
    const liveScenesByIdOrKey = new Map<string, SceneRow>();
    for (const row of scenesRef.current) {
      liveScenesByIdOrKey.set(row.scene_id, row);
      if (row.product_key) liveScenesByIdOrKey.set(row.product_key, row);
    }
    const targetScenesForBatch = itemIds
      .map(
        (id) =>
          liveScenesByIdOrKey.get(id) ??
          checkedScenesRef.current.get(id) ??
          findAgentSceneBatchOwner(agentWs, id)?.scene
      )
      .filter((s): s is SceneRow => Boolean(s));
    const hasExplicitEarthSearchProvider = targetScenesForBatch.some(
      (s) =>
        typeof s.provider === "string" &&
        s.provider.includes("element84.earth-search"),
    );
    const hasExplicitMpcProvider = targetScenesForBatch.some(
      (s) =>
        typeof s.provider === "string" &&
        (s.provider.includes("microsoft.planetary-computer")
          || s.provider === "mpc"
          || s.provider.includes("element84.earth-search")),
    );
    const hasExplicitNonMpcProvider = targetScenesForBatch.some(
      (s) =>
        typeof s.provider === "string" &&
        s.provider.trim().length > 0 &&
        !s.provider.includes("microsoft.planetary-computer") &&
        !s.provider.includes("element84.earth-search") &&
        s.provider !== "mpc",
    );
    const isMpcSentinel2Resource =
      isSentinel2L2a
      && (hasExplicitMpcProvider
        || (!hasExplicitNonMpcProvider && getActiveDatasetProvider("science.sentinel-2.l2a.v1") === "mpc"));
    const useOpticalBandDelivery =
      opticalDelivery
        ? opticalDelivery.deliveryForm === "analysis_bands" || opticalDelivery.kind === "hls" || hasExplicitEarthSearchProvider
        : isHlsResource || isMpcSentinel2Resource;
    const useMpcSafeArchive =
      opticalDelivery?.deliveryForm === "safe_archive"
      && isMpcSentinel2Resource
      && !hasExplicitEarthSearchProvider;
    const prepId =
      managedByConfirmation
        ? null
        : (preparationId ?? (itemId && !useOpticalBandDelivery && !useMpcSafeArchive
            ? null
            : `prep-batch-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`));
    const prepCount = scope === "all_matching" ? (admissibleCount ?? 1) : (itemIds.length || 1);
    if (isCurrentRequest()) {
      setTaskOutcomeNotice(null);
    }
    if (itemId) {
      setCreatingItemIds((prev) => withCreatePending(prev, itemId));
    } else {
      setDownloadBusy(true);
      setBatchCreating(true);
    }
    let fallbackPreparation: DesktopPendingDownloadPreparation | null = null;
    if (prepId) {
      const retryRequest = {
        batchId,
        revision,
        itemIds,
        outputRoot,
        concurrency,
        layout,
        includePreciseOrbit,
        includeDem,
        demConvertToWgs84Ellipsoid: effectiveDemWgs84,
        demExportSarscape: effectiveDemSarscape,
        demExtentMode: effectiveDemExtentMode,
        demTargetAoi: effectiveDemTargetAoi,
        demScenesSnapshot: effectiveDemScenes,
        includeGacos,
        gacosExtentMode: effectiveGacosExtentMode,
        gacosScenesSnapshot: effectiveGacosScenes,
        gacosStudyAreaName: effectiveGacosStudyAreaName,
        gacosStudyAreaGeometry: effectiveGacosStudyAreaGeometry,
        gacosStudyAreaBbox: effectiveGacosStudyAreaBbox,
        scope,
        allMatchPredicate,
        allMatchCompanionUnionBbox,
        excludedItemIds,
        selectionDigest,
        admissibleCount,
        overrideResourceId: currentResourceId,
        opticalDelivery,
        reacquireRequested,
        reconstructSafe,
        groupByTrackSubdir,
        extraS1EsdBursts,
        preparationId: prepId,
      };
      const initialBaselineTaskIds = snapshotBaselineTaskIds();
      const initialPrepCreatedAtMs = Date.now();
      fallbackPreparation = {
        id: prepId,
        title: humanPreparationTitle(currentResourceId),
        count: prepCount,
        outputRoot,
        status: "preparing",
        createdAtMs: initialPrepCreatedAtMs,
        sourceBatchId: batchId,
        baselineTaskIds: initialBaselineTaskIds,
        resourceId: currentResourceId,
        onRetry: async () => {
          await executeDownloadTask(retryRequest);
        },
      };
      setPendingDownloadPreparations((prev) => {
        const existing = prev.find((item) => item.id === prepId);
        const preservedPreparing = existing?.status === "preparing" ? existing : null;
        const preparation: DesktopPendingDownloadPreparation = {
          ...fallbackPreparation!,
          createdAtMs:
            typeof preservedPreparing?.createdAtMs === "number"
              ? preservedPreparing.createdAtMs
              : initialPrepCreatedAtMs,
          baselineTaskIds: Array.isArray(preservedPreparing?.baselineTaskIds)
            ? preservedPreparing.baselineTaskIds
            : initialBaselineTaskIds,
          ...(preservedPreparing?.createdTaskId
            ? { createdTaskId: preservedPreparing.createdTaskId }
            : {}),
        };
        fallbackPreparation = preparation;
        return prev.some((item) => item.id === prepId)
          ? prev.map((item) => (item.id === prepId ? preparation : item))
          : [preparation, ...prev];
      });
    }
    let stopOpticalObserver: (() => void) | null = null;
    const finishOpticalObserver = () => {
      const stop = stopOpticalObserver;
      stopOpticalObserver = null;
      stop?.();
    };
    let prepSettledAsFailed = false;
    try {
      let taskRef: {
        task_id: string;
        revision: number;
        created?: boolean;
        status?: string;
        warning?: string | null;
      } | null = null;
      if (useOpticalBandDelivery || useMpcSafeArchive) {
        if (opticalDelivery?.deliveryForm === "safe_archive") {
          const creds = await getCredentialStatus();
          const ensured = await ensureCdseCredentialSession(creds.ok ? creds.cdse : undefined);
          if (!ensured.ok || !ensured.value.authenticated) {
            throw {
              code: "CDSE_ACCOUNT_LOGIN_REQUIRED",
              message_zh: "需要登录 CDSE 后才能下载完整 SAFE 归档，请先在数据服务账号中配置 Copernicus Data Space 凭据。",
              retryable: false,
              needs_account: "cdse",
              needs_user_confirmation: false,
            } satisfies TypedError;
          }
        }
        const randomId = globalThis.crypto?.randomUUID?.();
        const taskId = `task-ui-${randomId || `${Date.now()}-${Math.random().toString(16).slice(2)}`}`;
        if (prepId) {
          if (fallbackPreparation) {
            fallbackPreparation = { ...fallbackPreparation, createdTaskId: taskId };
          }
          setPendingDownloadPreparations((prev) =>
            prev.map((item) =>
              item.id === prepId && item.status === "preparing"
                ? { ...item, createdTaskId: taskId }
                : item,
            ),
          );
        }
        const requestId = isHlsResource
          ? `hls-batch-${taskId}`
          : isSentinel2L1c
            ? `sentinel2-l1c-batch-${taskId}`
            : useMpcSafeArchive
              ? `sentinel2-archive-${taskId}`
              : `sentinel2-batch-${taskId}`;
        if (prepId && isTauriDesktopHost()) {
          stopOpticalObserver = observeOpticalPreparation(
            requestId,
            (rid) => getDesktopShellBridge().application.opticalPreparationProgress(rid),
            (progress) => {
              if (!progress) return;
              setPendingDownloadPreparations((prev) =>
                prev.map((item) =>
                  item.id === prepId && item.status === "preparing"
                    ? {
                        ...item,
                        preparedCount: progress.prepared_count,
                        count: progress.requested_count,
                        phase: progress.phase,
                      }
                    : item,
                ),
              );
            },
          );
        }
        const batchContext = {
          batch_id: batchId,
          created_at: new Date().toISOString(),
          aoi_name: aoiLabel,
          aoi_geojson: null,
          query: {},
          page_index: 0,
          page_size: RESULT_PAGE_SIZE,
          revision,
        };
        const chosenBandKeys =
          opticalDelivery?.bandKeys && opticalDelivery.bandKeys.length > 0
            ? opticalDelivery.bandKeys
            : isHlsResource
              ? currentResourceId === "science.hls.s30.v2"
                ? HLS_S30_SUPPORTED_BANDS
                : HLS_L30_SUPPORTED_BANDS
              : isSentinel2L1c
                ? SENTINEL2_L1C_BANDS.map((b) => b.key)
                : SENTINEL2_REFLECTANCE_BANDS.map((b) => b.key);
        const opticalRes = useMpcSafeArchive
          ? itemIds.length === 1 && scope === "row"
            ? await startSentinel2ArchiveDownload(
                outputRoot,
                itemIds[0],
                batchContext,
                taskId,
                requestId,
                concurrency,
                layout === "sar_dataset_processing",
              )
            : await startSentinel2ArchiveBatchDownload(
                outputRoot,
                itemIds,
                batchContext,
                taskId,
                requestId,
                concurrency,
              )
          : isHlsResource
            ? await startHlsBandBatchDownload(
                outputRoot,
                itemIds,
                chosenBandKeys,
                batchContext,
                taskId,
                requestId,
                concurrency,
              )
            : isSentinel2L1c
              ? await startSentinel2L1cBandBatchDownload(
                  outputRoot,
                  itemIds,
                  chosenBandKeys,
                  batchContext,
                  taskId,
                  requestId,
                  concurrency,
                )
              : itemIds.length === 1 && scope === "row"
                ? await startSentinel2BandDownload(
                    outputRoot,
                    itemIds[0],
                    chosenBandKeys,
                    batchContext,
                    taskId,
                    requestId,
                    concurrency,
                  )
                : await startSentinel2BandBatchDownload(
                    outputRoot,
                    itemIds,
                    chosenBandKeys,
                    batchContext,
                    taskId,
                    requestId,
                    concurrency,
                  );
        finishOpticalObserver();
        if (!opticalRes.ok || !opticalRes.task_id) {
          let cdseConfigured: boolean | undefined;
          if (isSentinel2L1c || isSentinel2L2a) {
            const creds = await getCredentialStatus().catch(() => null);
            if (creds?.ok) {
              cdseConfigured = hasSavedProviderLogin(creds.cdse);
            }
          }
          const resolved = resolveOpticalTaskCreationError({
            code: opticalRes.code,
            error: opticalRes.error,
            resourceId: currentResourceId,
            deliveryForm: opticalDelivery?.deliveryForm ?? null,
            cdseConfigured,
          });
          throw {
            ...resolved,
            resolved_message_zh: resolved.message_zh,
          };
        }
        const rawRevision = opticalRes.download_status?.revision;
        const normalizedRevision =
          typeof rawRevision === "number" && Number.isSafeInteger(rawRevision) && rawRevision >= 0
            ? rawRevision
            : 1;
        const rawState = opticalRes.download_status?.state;
        const normalizedStatus =
          typeof rawState === "string"
          && ["queued", "running", "paused", "completed", "failed", "cancelled", "interrupted"].includes(rawState)
            ? rawState
            : "queued";
        const rejectedCount =
          "admission" in opticalRes && opticalRes.admission
            ? (opticalRes.admission.rejected_count ?? 0)
            : 0;
        taskRef = {
          task_id: opticalRes.task_id,
          revision: normalizedRevision,
          created: true,
          status: normalizedStatus,
          ...(rejectedCount > 0
            ? { warning: `部分影像（${rejectedCount} 景）远端签名准备失败，其余影像已入队下载。` }
            : {}),
        };
      } else {
        taskRef = scope === "all_matching"
          ? await createAllMatchTask({
              batch_id: batchId,
              expected_revision: revision,
              predicate: allMatchPredicate ?? { version: 1 },
              excluded_item_ids: excludedItemIds ?? [],
              expected_selection_digest: selectionDigest ?? "",
              expected_admissible_count: admissibleCount ?? 0,
              output_root: outputRoot,
              concurrency,
              layout,
              ...(includePreciseOrbit !== undefined ? { include_precise_orbit: includePreciseOrbit } : {}),
              ...(reacquireRequested === true ? { reacquire_requested: true } : {}),
              ...(reconstructSafe === true ? { reconstruct_safe: true } : {}),
              ...(groupByTrackSubdir === true ? { group_by_track_subdir: true } : {}),
              ...(extraS1EsdBursts && extraS1EsdBursts.length > 0
                ? { extra_s1_esd_bursts: projectExtraS1EsdBurstInputs(extraS1EsdBursts) }
                : {}),
            })
          : await createTask(batchId, revision, itemIds, {
          output_root: outputRoot,
          concurrency,
          layout,
          ...(includePreciseOrbit !== undefined ? { include_precise_orbit: includePreciseOrbit } : {}),
          ...(reacquireRequested === true ? { reacquire_requested: true } : {}),
          ...(reconstructSafe === true ? { reconstruct_safe: true } : {}),
          ...(groupByTrackSubdir === true ? { group_by_track_subdir: true } : {}),
          ...(extraS1EsdBursts && extraS1EsdBursts.length > 0
            ? { extra_s1_esd_bursts: projectExtraS1EsdBurstInputs(extraS1EsdBursts) }
            : {}),
        });
      }
      if (!hasTaskReceipt(taskRef)) {
        const msg = translate("mapWorkbench.results.taskReceiptUnknown");
        if (prepId && fallbackPreparation) {
          const fallback = fallbackPreparation;
          prepSettledAsFailed = true;
          setPendingDownloadPreparations((prev) =>
            upsertFailedPendingPreparation(prev, fallback, { error: msg }),
          );
        }
        if (isCurrentRequest() && !managedByConfirmation) {
          setTaskOutcomeNotice({ tone: "danger", text: msg });
        }
        return { ok: false as const, errorMessage: msg };
      }
      finishOpticalObserver();
      if (prepId) {
        markPendingPreparationCreated(prepId, taskRef.task_id);
      }
      void taskOverviewSource.refreshNow().catch((refreshErr) => {
        console.warn("Refresh task overview after clearing preparation error:", refreshErr);
      });
      let notice = createTaskOutcomeNotice(taskRef);
      const companionWarnings: string[] = [];
      if (taskRef.warning) {
        companionWarnings.push(taskRef.warning);
      }
      if (includeGacos === true) {
        const excludedSet = new Set(excludedItemIds ?? []);
        const extraEsdIds = (extraS1EsdBursts ?? [])
          .map((b) => b.product_id.trim())
          .filter(Boolean);
        const gacosItemIds = scope === "all_matching"
          ? effectiveGacosScenes
              .filter((s) => !excludedSet.has(s.scene_id))
              .map((s) => s.scene_id)
          : Array.from(new Set([...itemIds, ...extraEsdIds]));
        const gacosOutcome = await executeCompanionGacosRequest({
          outputRoot,
          batchId,
          selectionScope: scope === "all_matching" ? "all_matching" : "selected",
          allMatchPredicate: allMatchPredicate
            ? (allMatchPredicate as unknown as Record<string, unknown>)
            : null,
          allMatchCompanionUnionBbox:
            scope === "all_matching" ? (allMatchCompanionUnionBbox ?? null) : null,
          excludedItemIds,
          extraS1EsdBursts: extraS1EsdBursts ? [...extraS1EsdBursts] : undefined,
          itemIds: gacosItemIds,
          scenes: effectiveGacosScenes,
          extentMode: effectiveGacosExtentMode,
          envelopeScenes: reconstructSafe === true,
          studyAreaName: effectiveGacosStudyAreaName,
          studyAreaGeometry: effectiveGacosStudyAreaGeometry,
          studyAreaBbox: effectiveGacosStudyAreaBbox,
        });
        if (gacosOutcome.ok) {
          if (notice) {
            notice = {
              ...notice,
              text: `${notice.text} · 已同步提交 GACOS 申请（共 ${gacosOutcome.requestGroupCount} 批，可在下载中心导入结果）`,
            };
          } else {
            notice = {
              tone: "neutral",
              text: `已同步提交 GACOS 大气延迟申请（共 ${gacosOutcome.requestGroupCount} 批，可在下载中心导入结果）`,
            };
          }
        } else if (isCurrentRequest()) {
          const isMissingGacosEmail =
            gacosOutcome.error.includes("GACOS 接收邮箱") ||
            gacosOutcome.error.includes("GACOS_EMAIL_NOT_CONFIGURED");
          if (isMissingGacosEmail) {
            try {
              window.sessionStorage?.setItem("eostage:companion-credential-notice", "1");
            } catch {
              // ignore storage errors
            }
            setInlineLoginError({
              code: "GACOS_EMAIL_NOT_CONFIGURED",
              message_zh: gacosOutcome.error,
              retryable: false,
              needs_user_confirmation: false,
              needs_account: "gacos",
              companion_setup: true,
            } as TypedError & { companion_setup?: boolean });
          }
          companionWarnings.push(`主影像下载已创建；GACOS 配套申请未完成：${gacosOutcome.error}`);
        }
      }
      if (includeDem === true) {
        const excludedSet = new Set(excludedItemIds ?? []);
        const extraEsdIds = (extraS1EsdBursts ?? [])
          .map((b) => b.product_id.trim())
          .filter(Boolean);
        const targetIdSet = new Set([...itemIds, ...extraEsdIds]);
        const baseDemScenes = scope === "all_matching"
          ? effectiveDemScenes.filter((s) => !excludedSet.has(s.scene_id))
          : effectiveDemScenes.filter(
              (s) => targetIdSet.has(s.scene_id) || (s.product_key ? targetIdSet.has(s.product_key) : false),
            );
        const demUnionEnvelopeScene =
          scope === "all_matching"
            ? buildAllMatchUnionEnvelopeScene(allMatchCompanionUnionBbox)
            : null;
        const demScenes = demUnionEnvelopeScene
          ? [...baseDemScenes, demUnionEnvelopeScene]
          : baseDemScenes;
        const demBbox = resolveAuxiliaryExtent(
          effectiveDemExtentMode,
          effectiveDemTargetAoi,
          demScenes,
          undefined,
          { envelopeScenes: reconstructSafe === true }
        );
        if (demBbox) {
          const demRes = await runCompanionCop30DemWithPrompt(
            demBbox,
            outputRoot,
            () => {
              setTaskOutcomeNotice({
                tone: "neutral",
                text: translate("mapWorkbench.desktop.companionDemCreated"),
              });
            },
            {
              convertToWgs84Ellipsoid: effectiveDemWgs84,
              exportSarscape: effectiveDemSarscape,
              allowExplicitBboxOverride:
                reconstructSafe === true ||
                effectiveDemExtentMode === "scene_coverage" ||
                effectiveDemExtentMode === "redraw_on_map",
            },
          );
          if (demRes.ok && notice) {
            notice = {
              ...notice,
              text: translate("mapWorkbench.desktop.withCompanionDemSuffix", { base: notice.text }),
            };
          } else if (!demRes.ok && !demRes.prompted && demRes.error) {
            companionWarnings.push(`参考 DEM 配套创建未完成：${demRes.error}`);
            // Preserve the real DEM failure notice instead of letting the main
            // task's neutral confirmation notice overwrite it below.
            setTaskOutcomeNotice({
              tone: "danger",
              text: demRes.error,
            });
            notice = null;
          }
        }
      }
      if (notice && isCurrentRequest()) {
        setTaskOutcomeNotice(notice);
      }
      const mergedWarning = mergeCompanionWarnings(companionWarnings);
      if (mergedWarning && isCurrentRequest()) {
        setTaskWarning(mergedWarning);
      }
      if (includeGacos === true || includeDem === true) {
        await taskOverviewSource.refreshNow().catch((refreshErr) => {
          console.warn("Refresh task overview after companion creation error:", refreshErr);
        });
      }
      if (originAgentSessionId) {
        void hydrateAgentSessionBatch(
          originAgentSessionId,
          batchId,
          revision,
          currentResourceId
        ).catch(() => {});
        if (scope === "checked") {
          const ws = peekAgentSessionWorkspaceState(originAgentSessionId);
          for (const b of ws?.batches ?? []) {
            pruneResultBatchCheckedIds(agentBatchViewKey(originAgentSessionId, b.batchId), itemIds);
          }
          if (!ws?.batches?.length && batchId) {
            pruneResultBatchCheckedIds(agentBatchViewKey(originAgentSessionId, batchId), itemIds);
          }
          if (activeAgentSessionIdRef.current === originAgentSessionId) {
            for (const id of itemIds) {
              agentCheckedScenesRef.current.delete(id);
            }
            setAgentCheckedSceneIds((previous) => {
              if (!itemIds.some((id) => previous.has(id))) return previous;
              const next = new Set(previous);
              for (const id of itemIds) next.delete(id);
              return next;
            });
          }
        }
      } else if (isCurrentRequest()) {
        void refreshLoadedRowStates(batchId, revision).catch((refreshErr) => {
          console.warn("Refresh batch rows after task creation error:", refreshErr);
        });
      }
      const shownBatch = batchFor(activeResourceIdRef.current);
      if (scope === "all_matching" && generation === sourceSwitchGenerationRef.current
        && displayedBatchRef.current === batchId && shownBatch?.batch_id === batchId && shownBatch.revision === revision) {
        setAllMatchingSelected(false);
        setExcludedSceneIds(new Set());
      }
      if (scope === "checked" && !originAgentSessionId) {
        pruneWorkbenchCheckedSceneIds(itemIds, batchId);
      }
      return { ok: true as const };
    } catch (err) {
      const typedErr = err as TypedError;
      if (typedErr?.needs_account) {
        const accountMsg =
          (typeof typedErr.message_zh === "string" && typedErr.message_zh.trim()) ||
          formatBridgeErrorValue(err) ||
          translate("mapWorkbench.desktop.actionFailed");
        if (prepId) {
          setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== prepId));
        }
        const current = batchFor(activeResourceIdRef.current);
        if (generation === sourceSwitchGenerationRef.current && displayedBatchRef.current === batchId
          && current?.batch_id === batchId && current.revision === revision) {
          setDownloadDrawerOpen(false);
          setPendingRetryAction({
            batchId,
            revision,
            itemIds: [...itemIds],
            excludedItemIds: excludedItemIds ? [...excludedItemIds] : undefined,
            selectionDigest,
            admissibleCount,
            outputRoot,
            concurrency,
            layout,
            includePreciseOrbit,
            includeDem,
            demConvertToWgs84Ellipsoid: effectiveDemWgs84,
            demExportSarscape: effectiveDemSarscape,
            demExtentMode: effectiveDemExtentMode,
            demTargetAoi: effectiveDemTargetAoi,
            demScenesSnapshot: effectiveDemScenes,
            includeGacos,
            gacosExtentMode: effectiveGacosExtentMode,
            gacosScenesSnapshot: effectiveGacosScenes,
            gacosStudyAreaName: effectiveGacosStudyAreaName,
            gacosStudyAreaGeometry: effectiveGacosStudyAreaGeometry,
            gacosStudyAreaBbox: effectiveGacosStudyAreaBbox,
            scope,
            overrideResourceId: currentResourceId,
            opticalDelivery,
            reacquireRequested,
            generation,
          });
          const isCompanionTriggered = Boolean(includePreciseOrbit || includeGacos);
          if (isCompanionTriggered) {
            try {
              window.sessionStorage?.setItem("eostage:companion-credential-notice", "1");
            } catch {
              // ignore storage errors
            }
          }
          if (typedErr.needs_account) {
            notifyAccountAuthInvalidated(typedErr.needs_account);
          }
          setInlineLoginError(
            isCompanionTriggered
              ? ({ ...typedErr, companion_setup: true } as TypedError & { companion_setup?: boolean })
              : typedErr
          );
        }
        return { ok: false as const, needsAccount: true as const, errorMessage: accountMsg };
      } else {
        const resolvedObj =
          err && typeof err === "object" ? (err as Record<string, unknown>) : null;
        const resolvedMsg =
          resolvedObj &&
          typeof resolvedObj.resolved_message_zh === "string" &&
          resolvedObj.resolved_message_zh.trim()
            ? resolvedObj.resolved_message_zh.trim()
            : null;
        const explicitAccountId =
          resolvedObj && typeof resolvedObj.actionAccountId === "string"
            ? (resolvedObj.actionAccountId as AccountId)
            : null;
        const explicitActionLabel =
          resolvedObj && typeof resolvedObj.actionLabel === "string"
            ? resolvedObj.actionLabel
            : null;
        const outcome = resolvedMsg
          ? { tone: "danger" as const, text: resolvedMsg }
          : createTaskOutcomeNotice(err);
        const errorText =
          outcome?.text ||
          (err instanceof Error && err.message.trim() ? err.message.trim() : null) ||
          formatBridgeErrorValue(err) ||
          translate("mapWorkbench.desktop.actionFailed");
        const fallbackAccountAction = explicitAccountId
          ? { actionAccountId: explicitAccountId, actionLabel: explicitActionLabel }
          : resolveAccountActionFromError(
              {
                ...(resolvedObj ?? {}),
                message: outcome?.text || (err instanceof Error ? err.message : undefined),
              },
              currentResourceId,
            );
        const actionAccountId = fallbackAccountAction.actionAccountId;
        const actionLabel = explicitActionLabel || fallbackAccountAction.actionLabel;
        if (actionAccountId) {
          notifyAccountAuthInvalidated(actionAccountId);
        }
        if (prepId && fallbackPreparation) {
          const fallback = fallbackPreparation;
          prepSettledAsFailed = true;
          setPendingDownloadPreparations((prev) =>
            upsertFailedPendingPreparation(prev, fallback, {
              error: errorText,
              actionAccountId,
              actionLabel,
            }),
          );
        }
        if (isCurrentRequest()) {
          if (!managedByConfirmation) {
            setTaskOutcomeNotice(outcome ?? { tone: "danger", text: errorText });
          }
          const missingInErr = detectMissingComponentsFromError(err, { sourceDatumOrDataset: currentResourceId });
          if (missingInErr.length > 0) {
            setRuntimeComponentPrompt({
              open: true,
              missingComponents: missingInErr,
              reason: "failed_task",
            });
          }
        }
        return { ok: false as const, errorMessage: errorText };
      }
    } finally {
      finishOpticalObserver();
      if (prepId && !prepSettledAsFailed && !managedByConfirmation) {
        setPendingDownloadPreparations((prev) =>
          prev.filter((item) => !(item.id === prepId && item.status === "preparing")),
        );
      }
      if (generation === sourceSwitchGenerationRef.current && displayedBatchRef.current === batchId) {
        if (itemId) {
          setCreatingItemIds((prev) => withoutCreatePending(prev, itemId));
        } else {
          setDownloadBusy(false);
          setBatchCreating(false);
        }
      }
    }
  }, [batchFor, refreshLoadedRowStates, runCompanionCop30DemWithPrompt, snapshotBaselineTaskIds, taskOverviewSource, translate, aoiLabel, workingGeometry, workingAoi]);

  const handleOpenNisarSubsetWorkspace = useCallback(async () => {
    const resId = activeResourceIdRef.current;
    const activeNisarLevel = isNisarLogicalResourceId(resId)
      ? resolveNisarProductLevel(productType || getWorkbenchToolOptions().nisarProductLevel)
      : "RSLC";
    const currentViewForNisar = batchFor(resId);
    const hasLoadedUnifiedBatch = Boolean(
      currentViewForNisar?.batch_id && displayedBatchRef.current === currentViewForNisar.batch_id
    );
    if (isNisarLogicalResourceId(resId) && (activeNisarLevel !== "RSLC" || !hasLoadedUnifiedBatch)) {
      if (activeNisarLevel === "SME2") {
        setTaskOutcomeNotice({
          tone: "danger",
          text: "NISAR SME2 属于 L3 土壤湿度粗分辨率网格产品，不支持单景雷达/地理编码子集裁剪，请直接加入下载队列。",
        });
        return;
      }
      if (scenesRef.current.length === 0) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: "请先执行 NISAR 检索并在结果中选择影像。",
        });
        return;
      }
      const checked = scenesRef.current.filter((sc) => checkedSceneIds.has(sc.scene_id));
      if (checked.length === 0) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: "请先在右侧结果列表勾选至少一景 NISAR 影像，再进入 AOI 裁剪。",
        });
        return;
      }
      const targetScenes = checked;
      let directRslcSelections: NisarSubsetSelection[] | undefined;
      let directCommonRslcSelections: NisarSubsetSelection[] | undefined;
      if (activeNisarLevel === "RSLC") {
        let cap = nisarSubsetCapability;
        if (!cap && isTauriDesktopHost()) {
          const res = await getNisarRemoteSubsetCapability().catch(() => null);
          if (res && res.ok) {
            cap = res.capability;
            setNisarSubsetCapability(cap);
          }
        }
        directRslcSelections = availableNisarSubsetSelectionsForSceneRows(cap, targetScenes);
        directCommonRslcSelections = commonNisarSubsetSelectionsForSceneRows(cap, targetScenes);
      }
      const freshLastDir = await hydrateLastDownloadDirFromDesktop();
      const initialOut = resolvePreferredDownloadDir({
        lastDir: freshLastDir,
        defaultRoot:
          nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
          nonTemporaryOutputDir(storageRootPath),
      });
      nisarMultiLevelSubmittedTaskRef.current = null;
      setNisarMultiLevelModalSession({
        productLevel: activeNisarLevel,
        band: isNisarSBandResourceId(resId) ? "S" : "L",
        scenes: targetScenes,
        outputRoot: initialOut,
        resourceId: resId,
        aoiName: aoiLabel || "当前研究区",
        aoiGeojson: workingGeometry ? structuredClone(workingGeometry) : null,
        rslcSelections: directRslcSelections,
        commonRslcSelections: directCommonRslcSelections,
      });
      return;
    }

    const currentView = batchFor(resId);
    if (!currentView?.batch_id || displayedBatchRef.current !== currentView.batch_id) {
      setTaskOutcomeNotice({ tone: "danger", text: "请先执行 NISAR 检索并在结果中选择影像。" });
      return;
    }
    const revision = currentView.revision ?? 0;
    setNisarSubsetOpenBusy(true);
    try {
      let cap = nisarSubsetCapability;
      if (!cap && isTauriDesktopHost()) {
        const res = await getNisarRemoteSubsetCapability().catch(() => null);
        if (res && res.ok) {
          cap = res.capability;
          setNisarSubsetCapability(cap);
        }
      }
      let eff = nisarEffectiveCapability;
      if (!eff && isTauriDesktopHost()) {
        const res = await getApplicationEffectiveCapability("capability.nisar-rslc.remote-subset.v1").catch(() => null);
        if (res && res.ok) {
          eff = res.status;
          setNisarEffectiveCapability(eff);
        }
      }
      const nisarScenes = scenesRef.current.filter((s) => isNisarRslcProduct(s.sar_product));
      if (nisarScenes.length === 0) {
        setTaskOutcomeNotice({ tone: "danger", text: "当前批次没有可进入裁剪工作区的 NISAR RSLC 影像。" });
        return;
      }
      const checkedNisar = nisarScenes.filter((sc) => checkedSceneIds.has(sc.scene_id));
      if (checkedNisar.length === 0) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: "请先在右侧结果列表勾选至少一景 NISAR RSLC 影像，再进入 AOI 裁剪。",
        });
        return;
      }
      const targetNisarScenes = checkedNisar;
      const selections = availableNisarSubsetSelectionsForScenes(
        cap,
        targetNisarScenes.map((scene) => scene.sar_product),
      );
      const commonSelections = commonNisarSubsetSelectionsForScenes(
        cap,
        targetNisarScenes.map((scene) => scene.sar_product),
      );
      const freshLastDir = await hydrateLastDownloadDirFromDesktop();
      const initialOut = resolvePreferredDownloadDir({
        lastDir: freshLastDir,
        defaultRoot:
          nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
          nonTemporaryOutputDir(storageRootPath),
      });
      nisarMultiLevelSubmittedTaskRef.current = null;
      setNisarMultiLevelModalSession({
        productLevel: "RSLC",
        band: isNisarSBandResourceId(resId) ? "S" : "L",
        scenes: targetNisarScenes,
        outputRoot: initialOut,
        batchId: currentView.batch_id,
        batchRevision: revision,
        rslcSelections: selections,
        commonRslcSelections: commonSelections,
      });
      setNisarSubsetPrepareError(null);
    } finally {
      setNisarSubsetOpenBusy(false);
    }
  }, [batchFor, nisarSubsetCapability, nisarEffectiveCapability, productType, sarDownloadPolicy, storageRootPath, workingGeometry, workingAoi, aoiLabel, checkedSceneIds, selectedSceneId]);

  const canRowOpticalAoiClip = useCallback(
    (scene: SceneRow) => classifyOpticalDerivedScene(scene).eligible,
    [],
  );

  const opticalClipSelectionScenes = useMemo(() => {
    return checkedScenes;
  }, [checkedScenes]);

  const opticalAoiClipDisabledReason = useMemo(() => {
    if (opticalClipSelectionScenes.length === 0) {
      return translate("panels.opticalAoiClip.blockedNoSelection");
    }
    const resolved = resolveOpticalDerivedSelection(opticalClipSelectionScenes);
    if (!resolved.ok) {
      return resolved.blockCode === "USGS_M2M_ARCHIVE_UNSUPPORTED"
        || resolved.blockCode === "CDSE_SAFE_ARCHIVE_UNSUPPORTED"
        || resolved.blockCode === "UNSUPPORTED_OPTICAL_SOURCE"
        ? translate("panels.opticalAoiClip.blockedUnsupportedSource")
        : translate("panels.opticalAoiClip.blockedNoSelection");
    }
    return null;
  }, [opticalClipSelectionScenes, translate]);

  const openOpticalAoiClipModal = useCallback(
    (targetScenes: readonly SceneRow[]) => {
      const startGeneration = sourceSwitchGenerationRef.current;
      const startRouteRev = routeGuardRef.current.getRouteRevision();
      const currentView = batchFor(activeResourceIdRef.current);
      if (!currentView?.batch_id || displayedBatchRef.current !== currentView.batch_id) {
        return;
      }
      const resolved = resolveOpticalDerivedSelection(targetScenes);
      if (!resolved.ok) {
        setTaskOutcomeNotice({
          tone: "danger",
          text:
            resolved.blockCode === "USGS_M2M_ARCHIVE_UNSUPPORTED"
              || resolved.blockCode === "CDSE_SAFE_ARCHIVE_UNSUPPORTED"
              || resolved.blockCode === "UNSUPPORTED_OPTICAL_SOURCE"
              ? translate("panels.opticalAoiClip.blockedUnsupportedSource")
              : translate("panels.opticalAoiClip.blockedNoSelection"),
        });
        return;
      }
      const outputRoot = resolvePreferredDownloadDir({
        defaultRoot:
          nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
          nonTemporaryOutputDir(storageRootPath),
      });
      const nextSession = {
        sourceGeneration: startGeneration,
        batchId: currentView.batch_id,
        revision: currentView.revision ?? 0,
        scenes: structuredClone([...targetScenes]),
        outputRoot,
        concurrency: sarDownloadPolicy?.max_concurrent_items || getTransferEnginePrefs().max_concurrent_tasks,
        aoiGeometry: workingGeometry ? structuredClone(workingGeometry) : null,
        aoiBbox: workingAoi ? structuredClone(workingAoi) : null,
        aoiLabel: aoiLabel || null,
      };
      void ensureRuntimeComponentsReady(["native-gis-runtime"], "optical_aoi_clip", {
        onInstalledContinue: () => {
          if (!routeGuardRef.current.isRouteCurrent(startRouteRev)) return;
          openOpticalAoiClipModal(targetScenes);
        },
      }).then(async (ready) => {
        if (!ready) return;
        const freshLastDir = await hydrateLastDownloadDirFromDesktop();
        const latestView = batchFor(activeResourceIdRef.current);
        if (
          !routeGuardRef.current.isRouteCurrent(startRouteRev)
          || sourceSwitchGenerationRef.current !== startGeneration
          || !latestView?.batch_id
          || latestView.batch_id !== nextSession.batchId
          || displayedBatchRef.current !== nextSession.batchId
        ) {
          return;
        }
        const freshOutputRoot = resolvePreferredDownloadDir({
          lastDir: freshLastDir,
          defaultRoot:
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath),
        });
        setOpticalAoiClipSession({ ...nextSession, outputRoot: freshOutputRoot });
      });
    },
    [aoiLabel, batchFor, ensureRuntimeComponentsReady, sarDownloadPolicy, storageRootPath, translate, workingAoi, workingGeometry],
  );

  const handleOpenBatchOpticalAoiClip = useCallback(() => {
    openOpticalAoiClipModal(opticalClipSelectionScenes);
  }, [openOpticalAoiClipModal, opticalClipSelectionScenes]);

  const handleOpenRowOpticalAoiClip = useCallback(
    (sceneId: string) => {
      const target = scenesRef.current.find((scene) => scene.scene_id === sceneId);
      if (target) openOpticalAoiClipModal([target]);
    },
    [openOpticalAoiClipModal],
  );

  const handleReviewNisarSubsetDraft = useCallback(async (draft: NisarSubsetWorkspaceDraft, checkedRows: NisarSubsetWorkspaceRow[]) => {
    const session = nisarSubsetWorkspaceSession;
    if (!session || nisarSubsetPrepareBusy) return;
    const freshLastDir = await hydrateLastDownloadDirFromDesktop();
    const outputRoot = resolvePreferredDownloadDir({
      lastDir: freshLastDir,
      defaultRoot:
        nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
        nonTemporaryOutputDir(storageRootPath),
    });
    if (!outputRoot) {
      setStorageRequiredPrompt(true);
      return;
    }
    if (!draft.requestedGeometry || !draft.selectedFrequency || draft.selectedPolarizations.length === 0) {
      setNisarSubsetPrepareError("裁剪草稿不完整，请重新检查 AOI、Frequency 和 Polarization。");
      return;
    }
    setNisarSubsetPrepareBusy(true);
    setNisarSubsetPrepareError(null);
    setNisarSubsetWorkspaceSession({ ...session, rows: structuredClone(checkedRows), draft: structuredClone(draft) });
    try {
      const preparedResult = await prepareNisarSubsetBatchV2({
        source_batch_id: draft.sourceBatchId,
        source_item_ids: session.rows
          .filter((row) => draft.selectedItemIds.includes(row.itemId))
          .map((row) => row.itemId),
        expected_workbench_revision: session.sourceBatchRevision,
        subset_draft_geometry: structuredClone(draft.requestedGeometry) as DesktopJsonObject,
        selected_frequency: draft.selectedFrequency,
        selected_frequencies: [draft.selectedFrequency],
        selected_polarizations: [...draft.selectedPolarizations],
      });
      if (!preparedResult.ok) throw new Error(formatBridgeError(preparedResult));
      const taskId = `nisar-subset-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
      const taskRequest: DesktopNisarConfirmSubsetBatchTaskV2Request = {
        source_batch_id: preparedResult.prepared.source_batch_id,
        expected_workbench_revision: preparedResult.prepared.workbench_revision,
        items: preparedResult.prepared.intents.map((item) => ({
          source_item_id: item.source_item_id,
          prepared_intent: structuredClone(item.intent),
        })),
        task_id: taskId,
        output_root: outputRoot,
        layout: sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct",
        concurrency: sarDownloadPolicy?.max_concurrent_items || getTransferEnginePrefs().max_concurrent_tasks,
        created_at: new Date().toISOString(),
      };
      setNisarSubsetConfirmation({
        prepared: structuredClone(preparedResult.prepared),
        taskRequest,
      });
    } catch (prepareError) {
      setNisarSubsetPrepareError("检查裁剪任务失败：" + formatBridgeError(prepareError));
    } finally {
      setNisarSubsetPrepareBusy(false);
    }
  }, [nisarSubsetWorkspaceSession, nisarSubsetPrepareBusy, sarDownloadPolicy, storageRootPath]);

  const abandonPendingNisarMultiLevelSubmission = useCallback(
    async (pending: UnstartedNisarSubmission | null) =>
      abandonUnstartedNisarSubmission({
        submission: pending,
        readFreshOverviewTasks: () => taskOverviewSource.refreshFresh(),
        cancelTask: (taskId, revision) => taskAction(taskId, revision, "cancel"),
        refreshOverview: () => taskOverviewSource.refreshNow(),
        onError: formatBridgeError,
      }),
    [taskOverviewSource],
  );

  const handleCloseNisarMultiLevelModal = useCallback(() => {
    const pending = nisarMultiLevelSubmittedTaskRef.current;
    nisarMultiLevelSubmittedTaskRef.current = null;
    setNisarMultiLevelModalSession(null);
    if (pending?.confirmedRequest || pending?.mayHavePersistedTask) {
      void abandonPendingNisarMultiLevelSubmission(pending).then((result) => {
        if (result.outcome === "cancelled" || result.outcome === "already_active") {
          setTaskOutcomeNotice({ tone: "neutral", text: result.noticeText });
        } else if (result.outcome === "cancel_failed") {
          setTaskOutcomeNotice({ tone: "danger", text: result.errorText });
        }
      });
    }
  }, [abandonPendingNisarMultiLevelSubmission]);

  const handleConfirmNisarSubsetBatch = useCallback(async (
    request: DesktopNisarConfirmSubsetBatchTaskV2Request,
    callerOptimisticToken?: OptimisticLastDownloadDirToken | null,
  ) => {
    const ownsOptimisticToken = callerOptimisticToken === undefined;
    const optimisticDirToken =
      ownsOptimisticToken && request.output_root?.trim()
        ? beginOptimisticLastDownloadDir(request.output_root.trim())
        : null;
    let taskCommitted = false;
    try {
      const alreadyConfirmed =
        nisarMultiLevelSubmittedTaskRef.current?.confirmedRequest?.task_id === request.task_id;
      let outcome: NisarSubsetSubmissionOutcome | null = null;
      if (!alreadyConfirmed) {
        const confirmed = await confirmNisarSubsetBatchTaskV2(request);
        if (!confirmed.ok) throw new Error(formatBridgeError(confirmed));
        if (nisarMultiLevelSubmittedTaskRef.current?.taskId === request.task_id) {
          nisarMultiLevelSubmittedTaskRef.current.confirmedRequest = request;
        }
      } else {
        outcome = await reconcileConfirmedNisarSubmissionBeforeStart({
          taskId: request.task_id,
          expectedOutputRoot: request.output_root,
          minSelectedCount: request.items.length,
          maxSelectedCount: request.items.length,
          readFreshOverviewTasks: () => taskOverviewSource.refreshFresh(),
        });
      }
      if (!outcome?.ready) {
        const started = await startNewlyConfirmedTask(request.task_id);
        if (!started.ok) throw new Error(formatBridgeError(started));
        outcome = await verifyNisarSubsetTaskEnteredQueue({
          snapshot: started,
          taskId: request.task_id,
          expectedOutputRoot: request.output_root,
          minSelectedCount: request.items.length,
          maxSelectedCount: request.items.length,
          readFreshOverviewTasks: () => taskOverviewSource.refreshFresh(),
        });
        if (!outcome.ready) {
          throw new Error("NISAR 裁剪任务尚未进入可调度状态，请刷新后重试。");
        }
      }
      taskCommitted = true;
      nisarMultiLevelSubmittedTaskRef.current = null;
      rememberLastDownloadDir(request.output_root);
      setNisarSubsetConfirmation(null);
      setNisarSubsetWorkspaceSession(null);
      setNisarSubsetPrepareError(null);
      setDownloadDrawerOpen(true);
      setTaskOutcomeNotice({ tone: outcome.noticeTone, text: outcome.noticeText });
      await taskOverviewSource.refreshNow();
    } catch (err) {
      if (!taskCommitted && optimisticDirToken) {
        rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
      }
      throw err;
    }
  }, [taskOverviewSource]);

  const handleSyncGeeResults = useCallback((payload: GeeSyncedResultsPayload) => {
    const compositeId = `gee-composite::${payload.assetId}`;
    const fallbackGeom = workingGeometry ?? bboxToGeoJsonPolygon(payload.bbox);
    const estBytes =
      typeof payload.estimatedMb === "number" && payload.estimatedMb > 0
        ? Math.round(payload.estimatedMb * 1024 * 1024)
        : null;
    const thumbUrl = payload.latestArtifact?.preview_data_url || "";
    const compositeRow: SceneRow = {
      product_key: compositeId,
      product_id: compositeId,
      scene_id: compositeId,
      provider: "Google Earth Engine",
      dataset: "science.gee.catalog.v1",
      file_name: `${payload.title} · AOI 云端合成 (${payload.matchedScenes} 景)`,
      platform: payload.assetId,
      product_type: `GEE 合成 (${payload.nativeScaleM}m)`,
      beam_mode: "",
      polarization: "",
      acquisition_datetime:
        payload.endDate || payload.startDate || "",
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "",
      file_size_remote: estBytes,
      footprint_bbox: payload.bbox,
      footprint_geojson: fallbackGeom,
      has_url: true,
      download_url: "",
      assets: thumbUrl
        ? [
            {
              role: "thumbnail",
              url: thumbUrl,
              file_name: "gee_composite.png",
              media_type: "image/png",
              size_bytes: null,
            },
          ]
        : [],
      native_metadata: {
        gee_asset_id: payload.assetId,
        is_gee_composite: true,
        native_scale_m: payload.nativeScaleM,
        matched_scenes: payload.matchedScenes,
        total_scenes: payload.totalScenes,
        start_date: payload.startDate,
        end_date: payload.endDate,
        max_cloud: payload.maxCloud,
        tile_url_template: payload.latestArtifact?.tile_url_template ?? null,
        thumbnail_url: thumbUrl || null,
      },
    };
    const sceneRows: SceneRow[] = (payload.scenes || []).slice(0, 50).map((sc) => {
      const rowId = `gee-scene::${sc.image_id}`;
      return {
        product_key: rowId,
        product_id: rowId,
        scene_id: rowId,
        provider: "Google Earth Engine",
        dataset: "science.gee.catalog.v1",
        file_name: sc.image_id,
        platform: payload.assetId,
        product_type: `GEE 单景 (${payload.nativeScaleM}m)`,
        beam_mode: "",
        polarization: "",
        acquisition_datetime:
          sc.acquisition_date || payload.endDate || payload.startDate || "",
        absolute_orbit: null,
        relative_orbit: null,
        path: null,
        frame: null,
        orbit_direction: "",
        footprint_bbox: payload.bbox,
        footprint_geojson: fallbackGeom,
        has_url: true,
        download_url: "",
        assets: [],
        native_metadata: {
          gee_asset_id: sc.image_id,
          collection_asset_id: payload.assetId,
          native_scale_m: payload.nativeScaleM,
          cloud_cover: sc.cloud_cover ?? null,
          max_cloud: payload.maxCloud,
        },
      };
    });
    const combined = [compositeRow, ...sceneRows];
    activateNonBatchSceneList(combined);
    setRowStates(new Map());
    setSearchError(null);
    setSourceViewError(null);
    const syncMsg = `GEE 云端检索结果已同步到右侧结果清单（合成层 1 项 + 单景影像 ${sceneRows.length} 景）。`;
    setInlineToolResult({ ok: true, message: syncMsg });
    setTaskOutcomeNotice({
      tone: "neutral",
      text: `GEE 云端检索已同步：合成图层 1 项 + 单景影像 ${sceneRows.length} 景`,
    });
  }, [workingGeometry, activateNonBatchSceneList]);

  const extractWaybackPeriodFromScene = useCallback(
    (scene: SceneRow | undefined): WaybackPeriodSelection | null => {
      if (!scene) return null;
      const meta = (scene.native_metadata ?? null) as Record<string, unknown> | null;
      const rawNum =
        typeof meta?.wayback_release_num === "string"
          ? meta.wayback_release_num.trim()
          : scene.scene_id.startsWith("wayback::")
            ? scene.scene_id.slice("wayback::".length).trim()
            : "";
      if (!isValidWaybackVersionId(rawNum)) return null;
      const capDates = Array.isArray(meta?.capture_dates) ? meta.capture_dates : [];
      const dateLabel =
        (typeof capDates[0] === "string" && capDates[0].trim()) ||
        (typeof meta?.wayback_release_date === "string" && meta.wayback_release_date.trim()) ||
        scene.acquisition_datetime ||
        rawNum;
      const label =
        typeof meta?.wayback_label === "string" && meta.wayback_label.trim()
          ? meta.wayback_label.trim()
          : scene.file_name || rawNum;
      return { releaseNum: rawNum, dateLabel, label };
    },
    [],
  );

  const syncWaybackPeriodsFromChecked = useCallback(
    (nextCheckedIds: ReadonlySet<string>, candidateScenes: readonly SceneRow[]) => {
      if (
        activeResourceIdRef.current !== "auxiliary.xyz-tiles.v1" ||
        getWorkbenchToolOptions().xyzTileSource !== "esri_wayback"
      ) {
        return;
      }
      const periods: WaybackPeriodSelection[] = [];
      for (const sc of candidateScenes) {
        if (!nextCheckedIds.has(sc.scene_id)) continue;
        const period = extractWaybackPeriodFromScene(sc);
        if (period) periods.push(period);
      }
      lastWaybackPeriodSigRef.current = periods.map((p) => p.releaseNum).join(",");
      updateWorkbenchToolOptions({ xyzWaybackSelectedPeriods: periods });
    },
    [extractWaybackPeriodFromScene],
  );

  const handleSyncWaybackResults = useCallback(
    (payload: WaybackSyncedResultsPayload) => {
      const toolOpts = getWorkbenchToolOptions();
      if (
        activeResourceIdRef.current !== "auxiliary.xyz-tiles.v1" ||
        toolOpts.xyzTileSource !== "esri_wayback"
      ) {
        return;
      }
      waybackVersionsCacheRef.current = payload.versions;
      let estPerPeriodBytes: number | null = null;
      const staticMax = getXyzSourceMaxZoom("esri_wayback");
      const maxZ =
        typeof toolOpts.xyzWaybackProbedMaxZoom === "number" &&
        Number.isFinite(toolOpts.xyzWaybackProbedMaxZoom)
          ? Math.min(staticMax, Math.max(1, Math.round(toolOpts.xyzWaybackProbedMaxZoom)))
          : staticMax;
      const wbZoomList = resolveEffectiveXyzZooms({
        draft: opticalDraftsRef.current["auxiliary.xyz-tiles.v1"] as Record<string, unknown> | undefined,
        toolZooms: toolOpts.xyzTileZooms,
        toolZoom: toolOpts.xyzTileZoom,
        maxZoom: maxZ,
      });
      if (workingAoi && wbZoomList.length > 0) {
        const est = estimateXyzTilesForBbox(workingAoi, wbZoomList, {
          source: "esri_wayback",
          exportFormat: toolOpts.xyzTileExportFormat,
          stitchMosaic: toolOpts.xyzTileStitchMosaic,
          compression: toolOpts.xyzTileCompression,
          includeOverviews: toolOpts.xyzTileBuildPyramids,
          maxZoomOverride: toolOpts.xyzWaybackProbedMaxZoom,
          aoiGeometry: workingGeometry,
          clipToAoi: toolOpts.xyzTileClipToAoi,
          coordSys: toolOpts.xyzTileCoordSys,
          overlaySource: toolOpts.xyzTileOverlaySource,
        });
        if (est && est.totalEstimatedOutputBytes > 0) {
          estPerPeriodBytes = est.totalEstimatedOutputBytes;
        }
      }
      const wbSingleArchive =
        toolOpts.xyzTileExportFormat === "mbtiles" ||
        toolOpts.xyzTileExportFormat === "pmtiles";
      const wbModeFlag = wbSingleArchive || !toolOpts.xyzTileStitchMosaic ? "nomosaic" : "mosaic";
      const wbPyrFlag = toolOpts.xyzTileBuildPyramids ? "pyramids" : "nopyramids";
      const rows = buildWaybackSceneRows({
        versions: payload.versions,
        scanResult: payload.scanResult,
        workingAoi,
        workingGeometry,
        estimatedPerPeriodBytes: estPerPeriodBytes,
      }).map((r) => {
        const p = extractWaybackPeriodFromScene(r);
        if (!workingAoi) return r;
        const rowProvenance: FrozenXyzSnapshot = {
          resourceId: "auxiliary.xyz-tiles.v1",
          aoi: { ...workingAoi },
          aoiGeometry: workingGeometry ? structuredClone(workingGeometry) : null,
          endDate: "",
          zoomList: [...wbZoomList],
          isWayback: true,
          waybackPeriods: p ? [{ ...p }] : [],
          isCustom: false,
          customUrl: toolOpts.xyzTileCustomUrl.trim(),
          srcPart: "esri_wayback",
          modeFlag: wbModeFlag,
          pyrFlag: wbPyrFlag,
          toolOptions: { ...toolOpts },
        };
        return {
          ...r,
          native_metadata: {
            ...(r.native_metadata && typeof r.native_metadata === "object" ? r.native_metadata : {}),
            xyz_row_provenance: rowProvenance,
          },
        };
      });
      const rowMap = new Map(rows.map((r) => [r.scene_id, r]));
      setNonBatchScenesActive(true);
      displayedBatchRef.current = null;
      setBatchDelivery(null);
      setScenes(rows);
      setBatchTotalCount(rows.length);
      setSearchError(null);
      setSourceViewError(null);

      setCheckedSceneIds((prev) => {
        const next = new Set<string>();
        checkedScenesRef.current.clear();
        for (const id of prev) {
          const match = rowMap.get(id);
          if (match) {
            next.add(id);
            checkedScenesRef.current.set(id, match);
          }
        }
        return next;
      });
      setSelectedSceneId((prev) => {
        if (prev && rowMap.has(prev)) return prev;
        const activeRowId = payload.activeVersionId ? `wayback::${payload.activeVersionId}` : "";
        if (activeRowId && rowMap.has(activeRowId)) return activeRowId;
        return rows[0]?.scene_id ?? null;
      });
    },
    [workingAoi, workingGeometry],
  );

  useEffect(() => {
    if (activeResourceId !== "auxiliary.xyz-tiles.v1") return;
    const toolOpts = getWorkbenchToolOptions();
    if (toolOpts.xyzTileSource !== "esri_wayback") return;
    if (!scenesRef.current.some((s) => s.scene_id.startsWith("wayback::"))) return;
    const staticMax = getXyzSourceMaxZoom("esri_wayback");
    const maxZ =
      typeof toolOpts.xyzWaybackProbedMaxZoom === "number" &&
      Number.isFinite(toolOpts.xyzWaybackProbedMaxZoom)
        ? Math.min(staticMax, Math.max(1, Math.round(toolOpts.xyzWaybackProbedMaxZoom)))
        : staticMax;
    const zoomList = resolveEffectiveXyzZooms({
      draft: opticalDrafts["auxiliary.xyz-tiles.v1"] as Record<string, unknown> | undefined,
      toolZooms: toolOpts.xyzTileZooms,
      toolZoom: toolOpts.xyzTileZoom,
      maxZoom: maxZ,
    });
    let estPerPeriodBytes: number | null = null;
    if (workingAoi && zoomList.length > 0) {
      const est = estimateXyzTilesForBbox(workingAoi, zoomList, {
        source: "esri_wayback",
        exportFormat: toolOpts.xyzTileExportFormat,
        stitchMosaic: toolOpts.xyzTileStitchMosaic,
        compression: toolOpts.xyzTileCompression,
        includeOverviews: toolOpts.xyzTileBuildPyramids,
        maxZoomOverride: toolOpts.xyzWaybackProbedMaxZoom,
        aoiGeometry: workingGeometry,
        clipToAoi: toolOpts.xyzTileClipToAoi,
        coordSys: toolOpts.xyzTileCoordSys,
        overlaySource: toolOpts.xyzTileOverlaySource,
      });
      if (est && est.totalEstimatedOutputBytes > 0) {
        estPerPeriodBytes = est.totalEstimatedOutputBytes;
      }
    }
    const wbSingleArchive =
      toolOpts.xyzTileExportFormat === "mbtiles" ||
      toolOpts.xyzTileExportFormat === "pmtiles";
    const wbModeFlag = wbSingleArchive || !toolOpts.xyzTileStitchMosaic ? "nomosaic" : "mosaic";
    const wbPyrFlag = toolOpts.xyzTileBuildPyramids ? "pyramids" : "nopyramids";
    const extra = {
      modeFlag: wbModeFlag,
      pyrFlag: wbPyrFlag,
      toolOptions: { ...toolOpts } as unknown as Record<string, unknown>,
      aoiGeometry: workingGeometry ?? null,
    };
    setScenes((prev) => {
      const next = syncWaybackRowsWithZoomEstimate(prev, estPerPeriodBytes, zoomList, extra);
      if (next === prev) return prev;
      for (const row of next) {
        if (checkedScenesRef.current.has(row.scene_id)) {
          checkedScenesRef.current.set(row.scene_id, row);
        }
      }
      return next as SceneRow[];
    });
  }, [activeResourceId, workingAoi, workingGeometry, opticalDrafts, toolOptionsNonce]);

  const handleSelectManualScene = useCallback((sceneId: string | null) => {
    setSelectedSceneId(sceneId);
    if (
      activeResourceIdRef.current === "auxiliary.xyz-tiles.v1" &&
      getWorkbenchToolOptions().xyzTileSource === "esri_wayback" &&
      sceneId?.startsWith("wayback::")
    ) {
      const releaseNum = sceneId.slice("wayback::".length).trim();
      if (isValidWaybackVersionId(releaseNum)) {
        updateWorkbenchToolOptions({ xyzWaybackVersionId: releaseNum });
      }
    }
  }, []);

  const handlePreviewWaybackScene = useCallback(
    (scene: SceneRow) => {
      const period = extractWaybackPeriodFromScene(scene);
      if (!period) return;
      const currentActiveId = getWorkbenchToolOptions().xyzWaybackVersionId;
      if (waybackPreviewActive && currentActiveId === period.releaseNum) {
        setWaybackPreviewActive(false);
        setWaybackPreviewOverlay(null);
        return;
      }
      setSelectedSceneId(scene.scene_id);
      updateWorkbenchToolOptions({ xyzWaybackVersionId: period.releaseNum });
      setWaybackPreviewActive(true);
    },
    [extractWaybackPeriodFromScene, waybackPreviewActive],
  );

  const handlePreviewGeeScene = useCallback(async (scene: SceneRow) => {
    const isComposite = scene.scene_id.startsWith("gee-composite::");
    const isScene = scene.scene_id.startsWith("gee-scene::");
    if (!isComposite && !isScene) return;
    const reqPreviewGen = ++geePreviewGenerationRef.current;
    const capturedModeGen = modeSwitchGenerationRef.current;
    const capturedSourceGen = sourceSwitchGenerationRef.current;
    const capturedResultVer = geodataResultVersionRef.current;
    const isCurrentPreviewRequest = () =>
      isMountedRef.current &&
      reqPreviewGen === geePreviewGenerationRef.current &&
      capturedModeGen === modeSwitchGenerationRef.current &&
      capturedSourceGen === sourceSwitchGenerationRef.current &&
      capturedResultVer === geodataResultVersionRef.current;
    const targetAssetId = scene.scene_id.slice(
      isComposite ? "gee-composite::".length : "gee-scene::".length,
    );
    const meta = (scene.native_metadata || {}) as Record<string, unknown>;
    const box = scene.footprint_bbox ?? workingAoi;
    if (!box) {
      setTaskOutcomeNotice({ tone: "danger", text: "请先绘制或选择研究区 AOI 再预览 GEE 图层。" });
      return;
    }
    const bboxTuple: [number, number, number, number] = [box.west, box.south, box.east, box.north];
    const reqStart = isComposite && typeof meta.start_date === "string" ? meta.start_date : undefined;
    const reqEnd = isComposite && typeof meta.end_date === "string" ? meta.end_date : undefined;
    const reqCloud = isComposite && typeof meta.max_cloud === "number" ? meta.max_cloud : undefined;
    try {
      const res = await geeCloudAnalyze({
        asset_id: targetAssetId,
        operation: "composite",
        reducer: "median",
        bbox: bboxTuple,
        ...(reqStart ? { start_date: reqStart } : {}),
        ...(reqEnd ? { end_date: reqEnd } : {}),
        ...(typeof reqCloud === "number" ? { max_cloud: reqCloud } : {}),
      });
      if (!isCurrentPreviewRequest()) {
        return;
      }
      if (res && typeof res.artifact_id === "string") {
        const record: GeeArtifactRecord = {
          artifact_id: res.artifact_id,
          title: res.title || scene.file_name || targetAssetId,
          dataset_id: targetAssetId,
          operation: "composite",
          bbox: Array.isArray(res.bbox) && res.bbox.length === 4 ? res.bbox : bboxTuple,
          start_date: reqStart ?? null,
          end_date: reqEnd ?? null,
          preview_data_url: res.preview_data_url ?? null,
          tile_url_template: res.tile_url_template ?? null,
          vis_min: res.vis_min ?? 0,
          vis_max: res.vis_max ?? 1,
          palette: Array.isArray(res.palette) ? res.palette : [],
          unit: res.unit || "",
          stats: res.stats,
          created_at: Math.floor(Date.now() / 1000),
        };
        pushGeeArtifactToMap(record, "single");
        setScenes((prev) =>
          prev.map((row) =>
            row.scene_id === scene.scene_id
              ? {
                  ...row,
                  native_metadata: {
                    ...(row.native_metadata || {}),
                    tile_url_template: record.tile_url_template ?? null,
                    thumbnail_url: record.preview_data_url ?? null,
                  },
                }
              : row,
          ),
        );
        emitTopToast({
          tone: "success",
          text: `已将「${scene.file_name || targetAssetId}」在线图层叠加到地图`,
        });
      }
    } catch (err: unknown) {
      if (!isCurrentPreviewRequest()) {
        return;
      }
      const msg = err instanceof Error ? err.message : String(err);
      setTaskOutcomeNotice({ tone: "danger", text: `GEE 图层预览失败：${msg}` });
    }
  }, [workingAoi]);

  const downloadGeeResultRow = useCallback(async (itemId: string): Promise<boolean> => {
    const isComposite = itemId.startsWith("gee-composite::");
    const isScene = itemId.startsWith("gee-scene::");
    if (!isComposite && !isScene) return false;
    const reqSearchToken = searchRunTokenRef.current;
    const capturedSourceGen = sourceSwitchGenerationRef.current;
    const capturedModeGen = modeSwitchGenerationRef.current;
    const capturedResultVer = geodataResultVersionRef.current;
    const capturedRouteRev = routeGuardRef.current.getRouteRevision();
    const isRouteCurrentForModal = () =>
      isMountedRef.current && routeGuardRef.current.isRouteCurrent(capturedRouteRev);
    const canUpdateGeeRowView = () =>
      isMountedRef.current &&
      searchRunTokenRef.current === reqSearchToken &&
      capturedSourceGen === sourceSwitchGenerationRef.current &&
      capturedModeGen === modeSwitchGenerationRef.current &&
      capturedResultVer === geodataResultVersionRef.current;
    const targetAssetId = itemId.slice(
      isComposite ? "gee-composite::".length : "gee-scene::".length,
    );
    const targetScene = scenesRef.current.find((sc) => sc.scene_id === itemId);
    const meta = (targetScene?.native_metadata || {}) as Record<string, unknown>;
    const box = targetScene?.footprint_bbox ?? workingAoi;
    if (!box) {
      setTaskOutcomeNotice({ tone: "danger", text: "请先划定研究区 AOI 再执行 GEE 下载。" });
      return true;
    }
    const outDir = resolvePreferredDownloadDir({
      defaultRoot:
        nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
        nonTemporaryOutputDir(storageRootPath),
    });
    const safeStem = targetAssetId.replace(/[^a-zA-Z0-9_-]+/g, "_").slice(0, 72);
    const explicitOutPath = outDir
      ? `${outDir.replace(/[\\/]+$/, "")}/gee_${safeStem}_${Date.now()}.tif`
      : undefined;
    const reqStart =
      isComposite
        ? (typeof meta.start_date === "string" ? meta.start_date : startDate || undefined)
        : undefined;
    const reqEnd =
      isComposite
        ? (typeof meta.end_date === "string" ? meta.end_date : endDate || undefined)
        : undefined;
    const reqCloud =
      isComposite && typeof meta.max_cloud === "number" ? meta.max_cloud : undefined;
    const res: any = await geeChunkedDownload({
      asset_id: targetAssetId,
      reducer: "median",
      bbox: [box.west, box.south, box.east, box.north],
      ...(reqStart ? { start_date: reqStart } : {}),
      ...(reqEnd ? { end_date: reqEnd } : {}),
      ...(typeof reqCloud === "number" ? { max_cloud: reqCloud } : {}),
      ...(explicitOutPath ? { output_path: explicitOutPath } : {}),
      use_preview_scale: false,
    });
    if (res?.quota_confirm_required === true) {
      if (
        capturedSourceGen === sourceSwitchGenerationRef.current &&
        capturedResultVer === geodataResultVersionRef.current
      ) {
        setTaskOutcomeNotice({
          tone: "neutral",
          text: String(
            res.message_zh ||
              "该区域按原生分辨率超过 9 个分块，请在左侧「GEE 云端计算与制图」面板确认全分辨率或选用轻量预览分辨率下载。",
          ),
        });
      }
      return true;
    }
    const savedPath =
      typeof res?.output_path === "string" && res.output_path.trim().length > 0
        ? res.output_path.trim()
        : "";
    const succeeded = res?.ok === true && savedPath.length > 0;
    const taskRecorded = res?.task_recorded === true;
    const realTaskId =
      succeeded && taskRecorded && typeof res?.task_id === "string" && res.task_id.trim()
        ? res.task_id.trim()
        : null;
    await taskOverviewSource.refreshNow().catch(() => {});
    const taskRecordedOk = taskRecorded && Boolean(realTaskId);
    if (!isMountedRef.current) {
      return Boolean(savedPath) && taskRecordedOk;
    }
    const isCurrentResultContext = canUpdateGeeRowView();
    if (!succeeded) {
      if (isCurrentResultContext) {
        const failMsg = String(res?.error || "GEE 分块拼接 GeoTIFF 下载未返回有效输出路径");
        emitTopToast({ tone: "danger", text: failMsg });
        setTaskOutcomeNotice({ tone: "danger", text: failMsg });
      }
      return false;
    }
    if (!isCurrentResultContext) {
      if (!taskRecordedOk) {
        const recordErr = String(res?.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
        emitTopToast({
          tone: "danger",
          text: translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
            base: translate("mapWorkbench.desktop.geeDownloadSaved", { path: savedPath }),
            error: recordErr,
          }),
        });
      }
      return Boolean(savedPath) && taskRecordedOk;
    }
    setScenes((prev) =>
      prev.map((sc) =>
        sc.scene_id === itemId
          ? {
              ...sc,
              native_metadata: {
                ...(sc.native_metadata || {}),
                already_downloaded: true,
                local_file_path: savedPath,
                ...(realTaskId ? { task_id: realTaskId } : {}),
              },
            }
          : sc,
      ),
    );
    if (taskRecordedOk && realTaskId) {
      setRowStates((prev) => {
        const next = new Map(prev);
        next.set(itemId, {
          item_id: itemId,
          task_id: realTaskId,
          task_status: "completed",
          item_status: "completed",
          actions: [],
        });
        return next;
      });
    }
    const baseMsg = translate("mapWorkbench.desktop.geeDownloadSaved", { path: savedPath });
    if (!taskRecordedOk) {
      const recordErr = String(res?.task_record_error || translate("mapWorkbench.desktop.taskRecordSaveFailed"));
      emitTopToast({
        tone: "danger",
        text: translate("mapWorkbench.desktop.downloadSavedButRecordFailed", {
          base: baseMsg,
          error: recordErr,
        }),
      });
    } else {
      emitTopToast({
        tone: "success",
        text: baseMsg,
      });
    }
    return Boolean(savedPath) && taskRecordedOk;
  }, [workingAoi, startDate, endDate, sarDownloadPolicy, storageRootPath, taskOverviewSource, translate]);

  const handleRowAction = useCallback(async (itemId: string, action: RowAction) => {
    const isAgentRoute = effectivePageRouteRef.current === "agent";
    const activeAgentSid = isAgentRoute ? activeAgentSessionIdRef.current : null;
    if (isAgentRoute && !activeAgentSid) {
      return;
    }
    const isAgentIsolatedCall = Boolean(isAgentRoute && activeAgentSid);
    if (isAgentIsolatedCall && (itemId.startsWith("gee-composite::") || itemId.startsWith("gee-scene::"))) {
      if (action === "open_folder") {
        const agentWsEarly = peekAgentSessionWorkspaceState(activeAgentSid);
        const sc = agentWsEarly?.scenes?.find((row) => row.scene_id === itemId);
        const localFile = sc?.native_metadata?.local_file_path;
        if (typeof localFile === "string" && localFile.trim()) {
          await openPath(localFile.trim());
        } else {
          setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.taskNotFound") });
        }
      }
      return;
    }

    if (!isAgentIsolatedCall && (itemId.startsWith("gee-composite::") || itemId.startsWith("gee-scene::"))) {
      if (action === "open_folder") {
        const sc = scenesRef.current.find((row) => row.scene_id === itemId);
        const localFile = sc?.native_metadata?.local_file_path;
        if (typeof localFile === "string" && localFile.trim()) {
          await openPath(localFile.trim());
        } else {
          setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.taskNotFound") });
        }
        return;
      }
      if (action === "download") {
        const reqGen = sourceSwitchGenerationRef.current;
        const reqRes = activeResourceIdRef.current;
        setCreatingItemIds((prev) => withCreatePending(prev, itemId));
        setDownloadDrawerOpen(true);
        try {
          await downloadGeeResultRow(itemId);
        } catch (err) {
          if (
            isMountedRef.current &&
            sourceSwitchGenerationRef.current === reqGen &&
            activeResourceIdRef.current === reqRes
          ) {
            setTaskOutcomeNotice({
              tone: "danger",
              text: formatBridgeErrorValue(err, { dataset: reqRes }),
            });
          }
        } finally {
          if (isMountedRef.current) {
            setCreatingItemIds((prev) => withoutCreatePending(prev, itemId));
          }
        }
      }
      return;
    }

    const completedRowSnap =
      lastCompletedGeodataSearchRef.current?.resourceId === activeResourceId
        ? lastCompletedGeodataSearchRef.current
        : null;
    const rowSceneLookup =
      scenesRef.current.find((s) => s.scene_id === itemId || s.product_key === itemId) ??
      checkedScenesRef.current.get(itemId);
    const rowSceneMeta = rowSceneLookup?.native_metadata as Record<string, unknown> | undefined;
    const rowToolOpts = completedRowSnap?.toolOptions ?? getWorkbenchToolOptions();
    const rowNisarTiers: ("validated" | "provisional")[] =
      Array.isArray(rowToolOpts.nisarReleaseTiers) && rowToolOpts.nisarReleaseTiers.length > 0
        ? rowToolOpts.nisarReleaseTiers
        : ["validated", "provisional"];
    const rowNisarLevel = isNisarLogicalResourceId(activeResourceId)
      ? resolveNisarProductLevel(
          (typeof rowSceneMeta?.product_level === "string" && rowSceneMeta.product_level.trim()) ||
            (typeof rowSceneMeta?.product_type === "string" && rowSceneMeta.product_type.trim()) ||
            completedRowSnap?.productType ||
            completedRowSnap?.toolOptions?.nisarProductLevel ||
            productType ||
            rowToolOpts.nisarProductLevel,
        )
      : null;
    const isNisarLBandMultiRoute = Boolean(
      rowNisarLevel &&
      !isNisarSBandResourceId(activeResourceId) &&
      (rowNisarLevel !== "RSLC" || rowNisarTiers.includes("validated")),
    );
    const isNisarSBandMultiRoute = Boolean(
      rowNisarLevel && isNisarSBandResourceId(activeResourceId) && rowNisarLevel !== "RSLC",
    );
    const dedicatedDataset =
      OPEN_GEODATA_RESOURCE_TO_DATASET[activeResourceId] ||
      (isNisarSBandMultiRoute
        ? "bhoonidhi_sband_products"
        : isNisarLBandMultiRoute
          ? "nisar_products"
          : undefined);
    const isOpticalGranule =
      activeResourceId.startsWith("science.sentinel-2.")
      || activeResourceId.includes("landsat")
      || activeResourceId.startsWith("science.hls.");
    const isGeeProvider = !isOpticalGranule && getActiveDatasetProvider(activeResourceId) === "gee";
    const isSwotL2MultiRoute = activeResourceId === "science.swot.l2-hr.hydrology.v1";
    if (!isAgentIsolatedCall && (isNisarLBandMultiRoute || isSwotL2MultiRoute) && action === "download") {
      if (isSourceSearchOnly(activeResourceId)) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: translate("mapWorkbench.desktop.enmapSearchOnlyNotice"),
        });
        return;
      }
      const toolOpts = getWorkbenchToolOptions();
      const directOut = resolvePreferredDownloadDir({
        defaultRoot:
          nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
          nonTemporaryOutputDir(storageRootPath),
      });
      if (!directOut) {
        pendingStorageResumeRef.current = { type: "row", itemId };
        setStorageRequiredPrompt(true);
        return;
      }
      const frozenSnapAoi = completedRowSnap?.workingAoi ?? workingAoi ?? null;
      const frozenSnapGeom = completedRowSnap?.workingGeometry ?? workingGeometry ?? null;
      setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
        sourceBatchId: `geodata-direct-${activeResourceId}`,
        sourceBatchRevision: 0,
        selectionScope: "exact_item",
        selectedProductIds: [itemId],
        frozenResourceId: activeResourceId,
        frozenAoiBbox: frozenSnapAoi ? { ...frozenSnapAoi } : null,
        frozenAoiGeometry: frozenSnapGeom ? structuredClone(frozenSnapGeom) : null,
        frozenSelectedScenes: rowSceneLookup ? [rowSceneLookup] : [],
        acquisition: {
          kind: "generic_sar",
          frozenParameters: {
            asf_full_scene: true,
            dataset_label: humanPreparationTitle(activeResourceId),
            product_level: rowNisarLevel || undefined,
            resource_id: activeResourceId,
          },
        },
        destinationPrefill: directOut,
        layout: "direct",
        taskPolicy: sarDownloadPolicy?.mode || "default",
        concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
      }));
      return;
    }
    if (!isAgentIsolatedCall && (dedicatedDataset || activeResourceId === "auxiliary.xyz-tiles.v1" || isGeeProvider)) {
      if (action === "download") {
        if (isSourceSearchOnly(activeResourceId)) {
          setTaskOutcomeNotice({
            tone: "danger",
            text: translate("mapWorkbench.desktop.enmapSearchOnlyNotice"),
          });
          return;
        }
        if (activeResourceId === "auxiliary.xyz-tiles.v1") {
          const rowScene =
            scenesRef.current.find((s) => s.scene_id === itemId || s.product_key === itemId) ??
            checkedScenesRef.current.get(itemId);
          const frozenPeriod = extractWaybackPeriodFromScene(rowScene);
          const rowProvenance = (rowScene?.native_metadata as Record<string, any> | undefined)
            ?.xyz_row_provenance as FrozenXyzSnapshot | undefined;
          if (!canStartWaybackRowDownload(rowProvenance)) {
            const msg = WORKBENCH_LOCALE_TEXT[locale].xyz.emptyZoomSelectionErr;
            setSearchError(msg);
            setTaskOutcomeNotice({ tone: "danger", text: msg });
            return;
          }
          setCreatingItemIds((prev) => withCreatePending(prev, itemId));
          try {
            await handleTriggerSearch({
              forceDownload: true,
              targetItemId: itemId,
              explicitWaybackPeriods: frozenPeriod ? [frozenPeriod] : undefined,
              frozenXyzSnapshot: rowProvenance,
              frozenSelectedScenes: rowScene ? [rowScene] : undefined,
            });
            void taskOverviewSource.refreshNow().catch(() => {});
          } finally {
            setCreatingItemIds((prev) => withoutCreatePending(prev, itemId));
          }
          return;
        }
        const toolOpts = getWorkbenchToolOptions();
        const directOut = resolvePreferredDownloadDir({
          defaultRoot:
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath),
        });
        if (!directOut) {
          pendingStorageResumeRef.current = { type: "row", itemId };
          setStorageRequiredPrompt(true);
          return;
        }
        const rowScene = scenes.find((s) => s.scene_id === itemId || s.product_key === itemId);
        const rowMeta = (rowScene?.native_metadata ?? null) as Record<string, unknown> | null;
        if (rowMeta?.downloadable === false) {
          const orderUrl =
            typeof rowMeta.order_url === "string" && rowMeta.order_url.trim()
              ? rowMeta.order_url.trim()
              : "https://earthexplorer.usgs.gov/";
          setTaskOutcomeNotice({
            tone: "danger",
            text: translate("mapWorkbench.desktop.usgsDeclassOrderNotice", { id: itemId, url: orderUrl }),
          });
          return;
        }
        const completedSnap =
          lastCompletedGeodataSearchRef.current?.resourceId === activeResourceId
            ? lastCompletedGeodataSearchRef.current
            : null;
        const frozenSnapAoi = completedSnap?.workingAoi ?? workingAoi ?? null;
        const frozenSnapGeom = completedSnap?.workingGeometry ?? workingGeometry ?? null;
        const estBytes = typeof rowScene?.file_size_remote === "number" && rowScene.file_size_remote > 0
          ? rowScene.file_size_remote
          : 0;
        const frozenLevelSource =
          (typeof rowMeta?.product_level === "string" && rowMeta.product_level.trim()) ||
          (typeof rowMeta?.product_type === "string" && rowMeta.product_type.trim()) ||
          completedSnap?.productType ||
          completedSnap?.toolOptions?.nisarProductLevel ||
          productType ||
          toolOpts.nisarProductLevel;
        const activeLevel = isNisarLogicalResourceId(activeResourceId)
          ? resolveNisarProductLevel(frozenLevelSource)
          : undefined;
        const rowAlias = typeof rowMeta?.dataset_alias === "string" && rowMeta.dataset_alias.trim()
          ? rowMeta.dataset_alias.trim()
          : "";
        const rowRawId = typeof rowMeta?.id === "string" && rowMeta.id.trim()
          ? rowMeta.id.trim()
          : "";
        setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
          sourceBatchId: `geodata-direct-${activeResourceId}`,
          sourceBatchRevision: 0,
          selectionScope: "exact_item",
          selectedProductIds: [itemId],
          frozenResourceId: activeResourceId,
          frozenAoiBbox: frozenSnapAoi ? { ...frozenSnapAoi } : null,
          frozenAoiGeometry: frozenSnapGeom ? structuredClone(frozenSnapGeom) : null,
          frozenSelectedScenes: rowScene ? [rowScene] : [],
          acquisition: {
            kind: "generic_sar",
            frozenParameters: {
              dedicated_geodata: true,
              dataset_label: humanPreparationTitle(activeResourceId),
              product_level: activeLevel,
              estimated_total_bytes: estBytes,
              resource_id: activeResourceId,
              frozen_geodata_snapshot: {
                ...(completedSnap ?? {
                  resourceId: activeResourceId,
                  datasetProvider: getActiveDatasetProvider(activeResourceId),
                  geeAssetId:
                    toolOpts.geeAssetId && toolOpts.geeAssetId !== "ALL"
                      ? toolOpts.geeAssetId
                      : undefined,
                  startDate,
                  endDate,
                  aoiLabel,
                  workingAoi: workingAoi ?? null,
                  workingGeometry: workingGeometry ?? null,
                  orbitDirection,
                  productType,
                  toolOptions: { ...toolOpts },
                }),
                ...(rowAlias ? { datasetAliases: { [itemId]: rowAlias } } : {}),
                ...(rowRawId ? { rawItemIds: { [itemId]: rowRawId } } : {}),
                rowGeeAssets: (() => {
                  const rowAsset =
                    (typeof rowMeta?.gee_asset_id === "string" && rowMeta.gee_asset_id.trim()) ||
                    (itemId.startsWith("gee-public::") ? itemId.slice("gee-public::".length) : "");
                  return rowAsset ? { [itemId]: rowAsset } : undefined;
                })(),
              },
            },
          },
          destinationPrefill: directOut,
          layout: "direct",
          taskPolicy: sarDownloadPolicy?.mode || "default",
          concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
        }));
        return;
      }
      if (action === "open_folder") {
        const rowTaskId = rowStates.get(itemId)?.task_id;
        const rowTask = rowTaskId ? c1Tasks.find((t) => t.task_id === rowTaskId) : undefined;
        if (!rowTask) {
          setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.taskNotFound") });
          return;
        }
        try {
          await handleOpenTaskOutput({ task_id: rowTask.task_id, revision: rowTask.revision });
        } catch (err) {
          setTaskOutcomeNotice({ tone: "danger", text: resolveTaskActionErrorText(err, translate("mapWorkbench.desktop.openOutputFailed")) });
        }
      }
      return;
    }

    const agentWs = isAgentIsolatedCall
      ? peekAgentSessionWorkspaceState(activeAgentSid)
      : null;
    const agentSceneOwner = isAgentIsolatedCall
      ? findAgentSceneBatchOwner(agentWs, itemId)
      : null;

    if (action === "open_folder" && isAgentIsolatedCall) {
      const rowTaskId = agentWs?.rowStates?.get(itemId)?.task_id;
      const rowTask = rowTaskId ? c1Tasks.find((t) => t.task_id === rowTaskId) : undefined;
      if (!rowTask) {
        setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.taskNotFound") });
        return;
      }
      try {
        await handleOpenTaskOutput({ task_id: rowTask.task_id, revision: rowTask.revision });
      } catch (err) {
        setTaskOutcomeNotice({ tone: "danger", text: resolveTaskActionErrorText(err, translate("mapWorkbench.desktop.openOutputFailed")) });
      }
      return;
    }

    const currentView = isAgentIsolatedCall
      ? agentSceneOwner
        ? {
            batch_id: agentSceneOwner.batchId,
            revision: agentSceneOwner.revision,
            resource_id: agentSceneOwner.resourceId ?? agentWs?.resourceId ?? "",
          }
        : agentWs?.batchId
          ? {
              batch_id: agentWs.batchId,
              revision: 0,
              resource_id: agentWs.resourceId ?? "",
            }
          : null
      : batchFor(activeResourceId);

    if (
      !currentView?.batch_id ||
      (!isAgentIsolatedCall &&
        (displayedBatchRef.current !== currentView.batch_id ||
          activeResourceIdRef.current !== activeResourceId))
    ) {
      return;
    }
    const targetResourceId = isAgentIsolatedCall
      ? (agentSceneOwner?.resourceId ?? agentWs?.resourceId ?? "")
      : activeResourceId;
    if (!targetResourceId) {
      return;
    }

    if (action === "download") {
      const outputRoot = isAgentIsolatedCall
        ? resolveAgentSessionDefaultOutputRoot(activeAgentSessionIdRef.current)
        : resolvePreferredDownloadDir({
            defaultRoot:
              nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
              nonTemporaryOutputDir(storageRootPath),
          });
      if (!outputRoot) {
        pendingStorageResumeRef.current = { type: "row", itemId };
        setStorageRequiredPrompt(true);
        return;
      }
      // Landsat C2 L2（MPC）：进入 LandsatDownloadConfirmation（支持 COG 文件集挑选 / USGS .tar 交付与断点准备）
      const rowScene =
        agentSceneOwner?.scene ??
        scenes.find((s) => s.scene_id === itemId || s.product_key === itemId);
      if (rowScene && isMpcLandsatScene(rowScene)) {
        const batchSettings = confirmedDownloadSettings?.batchId === currentView.batch_id
          ? confirmedDownloadSettings
          : null;
        setLandsatDownloadRequest({
          sourceGeneration: sourceSwitchGenerationRef.current,
          batchContext: {
            batch_id: currentView.batch_id,
            created_at: new Date().toISOString(),
            aoi_name: (isAgentIsolatedCall ? agentWs?.aoiLabel : aoiLabel) || "",
            aoi_geojson: ((isAgentIsolatedCall ? agentWs?.workingGeometry : workingGeometry) as Json) ?? null,
            page_index: 0,
            page_size: RESULT_PAGE_SIZE,
            total_count: effectiveBatchTotalCount,
            checked_count: 1,
            revision: currentView.revision ?? 0,
            query: {},
          },
          itemIds: [itemId],
          outputRoot: batchSettings?.outputRoot ?? outputRoot,
          concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
          taskPolicy: sarDownloadPolicy?.mode || "default",
          isAgentSessionBatch: isAgentIsolatedCall,
        });
        return;
      }
      const batchSettings = confirmedDownloadSettings?.batchId === currentView.batch_id
        ? confirmedDownloadSettings
        : null;
      const prefillOutputRoot = batchSettings?.outputRoot ?? outputRoot;
      const concurrency = batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks;
      const layout = batchSettings?.layout ?? (sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct");
      if (isBandSelectableOpticalResource(targetResourceId)) {
        const reqSourceGen = sourceSwitchGenerationRef.current;
        const reqModeGen = modeSwitchGenerationRef.current;
        const reqRouteRev = routeGuardRef.current.getRouteRevision();
        const reqAgentSessionId = activeAgentSessionIdRef.current;
        const reqOpticalSeq = routeGuardRef.current.nextOpticalDraftSeq();
        const opticalDraft = await buildOpticalDownloadDraft({
          resourceId: targetResourceId,
          batchId: currentView.batch_id,
          revision: currentView.revision ?? 0,
          selectionScope: "exact_item",
          selectedProductIds: [itemId],
          outputRoot: prefillOutputRoot,
          concurrency,
          layout,
          targetScenes: rowScene ? [rowScene] : [],
          prefillOpticalDelivery: batchSettings?.opticalDelivery,
          ...(isAgentIsolatedCall
            ? {
                aoiBboxOverride: agentWs?.workingAoi ?? null,
                aoiGeometryOverride: agentWs?.workingGeometry ?? null,
              }
            : {}),
        });
        const staleNonAgent =
          !isAgentIsolatedCall &&
          (sourceSwitchGenerationRef.current !== reqSourceGen ||
            modeSwitchGenerationRef.current !== reqModeGen ||
            activeResourceIdRef.current !== targetResourceId);
        const staleAgent =
          isAgentIsolatedCall &&
          (effectivePageRouteRef.current !== "agent" ||
            activeAgentSessionIdRef.current !== reqAgentSessionId);
        if (
          !isMountedRef.current ||
          !routeGuardRef.current.isOpticalDraftCurrent(reqRouteRev, reqOpticalSeq) ||
          staleNonAgent ||
          staleAgent
        ) {
          return;
        }
        setDownloadConfirmationDraft(opticalDraft);
        return;
      }
      const productTypeStr = rowScene?.product_type?.trim().toUpperCase() || (isAgentIsolatedCall ? "SLC" : productType || "SLC");
      const isBurst =
        targetResourceId === "science.sentinel-1.slc-burst.v1" ||
        targetResourceId.includes("slc-burst") ||
        productTypeStr === "SLC-BURST" ||
        productTypeStr === "BURST" ||
        rowScene?.dataset?.trim().toUpperCase() === "SLC-BURST" ||
        rowScene?.product_type?.trim().toUpperCase() === "SLC-BURST" ||
        rowScene?.product_type?.trim().toUpperCase() === "BURST";
      const effectiveProductTypeStr = isBurst ? "SLC-BURST" : productTypeStr;
      const orbitApplicable = isSentinel1OrbitApplicable(targetResourceId, effectiveProductTypeStr);
      const sarCompanionApplicable = isSentinel1Resource(targetResourceId);
      const orbitPreference = orbitApplicable
        ? (companionStateRef.current.preciseOrbit ?? getPreciseOrbitPreference(targetResourceId, effectiveProductTypeStr))
        : false;
      const gacosPreference = sarCompanionApplicable
        ? Boolean(companionStateRef.current.gacos)
        : false;
      const demPreference = sarCompanionApplicable
        ? Boolean(companionStateRef.current.dem)
        : false;
      const sentinel1Slc =
        !isBurst &&
        (targetResourceId === "science.sentinel-1.standard.v1" || targetResourceId.includes("sentinel-1")) &&
        effectiveProductTypeStr === "SLC";

      const rowDraftAoiBbox = isAgentIsolatedCall
        ? (agentWs?.workingAoi ?? null)
        : workingAoi;
      const rowDraftAoiGeometry = isAgentIsolatedCall
        ? (agentWs?.workingGeometry ?? null)
        : workingGeometry;
      setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
        sourceBatchId: currentView.batch_id,
        sourceBatchRevision: currentView.revision ?? 0,
        selectionScope: "exact_item",
        selectedProductIds: [itemId],
        frozenResourceId: targetResourceId,
        frozenAoiBbox: rowDraftAoiBbox ? { ...rowDraftAoiBbox } : null,
        frozenAoiGeometry: rowDraftAoiGeometry ? structuredClone(rowDraftAoiGeometry) : null,
        frozenSelectedScenes: rowScene ? [rowScene] : [],
        acquisition: {
          kind: sentinel1Slc ? "sentinel1" : isBurst ? "burst" : "generic_sar",
          frozenParameters: {
            ...(orbitApplicable
              ? {
                  allow_companion_orbit: true,
                  download_orbit: orbitPreference,
                  allow_companion_gacos: true,
                  request_gacos: gacosPreference,
                  source_key: getOrbitPreferenceSourceKey(targetResourceId, effectiveProductTypeStr),
                }
              : sarCompanionApplicable
                ? {
                    request_gacos: gacosPreference,
                  }
                : {}),
            ...(sarCompanionApplicable
              ? {
                  request_dem: demPreference,
                  dem_convert_to_wgs84_ellipsoid:
                    companionStateRef.current.demConvertToWgs84Ellipsoid ??
                    true,
                  dem_export_sarscape:
                    companionStateRef.current.demExportSarscape ??
                    true,
                }
              : {}),
          },
        },
        destinationPrefill: prefillOutputRoot,
        layout,
        taskPolicy: sarDownloadPolicy?.mode || "default",
        concurrency,
      }));
      return;
    } else if (action === "pause" || action === "resume" || action === "retry") {
      const row = (isAgentIsolatedCall ? agentWs?.rowStates : rowStates)?.get(itemId);
      if (row?.task_id) {
        const knownRevision = c1Tasks.find((t) => t.task_id === row.task_id)?.revision;
        try {
          await taskActionRunner.run(row.task_id, action, knownRevision);
        } catch (err) {
          const msgZh = resolveTaskActionErrorText(err, translate("mapWorkbench.desktop.actionFailed"));
          setTaskOutcomeNotice({ tone: "danger", text: msgZh });
          return;
        }
        try {
          await taskOverviewSource.refreshNow();
          const safeCurrentRevision =
            typeof currentView.revision === "number" ? currentView.revision : 0;
          // Refresh loaded pages via getBatchPage in an independent try block.
          await refreshLoadedRowStates(currentView.batch_id, safeCurrentRevision);
        } catch (refreshErr) {
          console.warn("Refresh batch page after row action error:", refreshErr);
        }
      }
    } else if (action === "open_folder") {
      // 打开该行任务的保存目录；没有对应任务时如实提示，不用编造路径兜底
      const rowTaskId = rowStates.get(itemId)?.task_id;
      const rowTask = rowTaskId ? c1Tasks.find((t) => t.task_id === rowTaskId) : undefined;
      if (!rowTask) {
        setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.taskNotFound") });
        return;
      }
      try {
        await handleOpenTaskOutput({ task_id: rowTask.task_id, revision: rowTask.revision });
      } catch (err) {
        setTaskOutcomeNotice({ tone: "danger", text: resolveTaskActionErrorText(err, translate("mapWorkbench.desktop.openOutputFailed")) });
      }
    }
  }, [sourceViews, activeResourceId, productType, rowStates, storageRootPath, sarDownloadPolicy, c1Tasks, taskActionRunner, taskOverviewSource, handleOpenTaskOutput, handleTriggerSearch, downloadGeeResultRow, scenes, aoiLabel, confirmedDownloadSettings, batchFor, loadingBatch, refreshLoadedRowStates, translate]);

  // 批量下载勾选场景
  const handleDownloadChecked = useCallback(async (overrideOutputRoot?: unknown) => {
    const explicitResumedOutputRoot =
      typeof overrideOutputRoot === "string" ? nonTemporaryOutputDir(overrideOutputRoot) : "";
    if (effectivePageRouteRef.current === "agent") {
      const agentSid = activeAgentSessionIdRef.current;
      if (!agentSid || agentCheckedSceneIds.size === 0) return;
      const outputRoot = explicitResumedOutputRoot || resolveAgentSessionDefaultOutputRoot(agentSid);
      if (!outputRoot) {
        pendingStorageResumeRef.current = { type: "checked" };
        setStorageRequiredPrompt(true);
        return;
      }
      const agentWs = peekAgentSessionWorkspaceState(agentSid);
      const byBatch = new Map<
        string,
        { batchId: string; revision: number; resourceId: string; ids: string[]; scenes: SceneRow[] }
      >();
      for (const id of agentCheckedSceneIds) {
        const owner = findAgentSceneBatchOwner(agentWs, id);
        if (!owner) continue;
        const resolvedRes = owner.resourceId ?? agentWs?.resourceId ?? "";
        if (!resolvedRes) continue;
        const group = byBatch.get(owner.batchId) ?? {
          batchId: owner.batchId,
          revision: owner.revision,
          resourceId: resolvedRes,
          ids: [],
          scenes: [],
        };
        group.ids.push(id);
        group.scenes.push(owner.scene);
        byBatch.set(owner.batchId, group);
      }
      const groups = Array.from(byBatch.values());
      if (groups.length === 0) return;
      if (groups.length === 1) {
        const grp = groups[0];
        const batchSettings = confirmedDownloadSettings?.batchId === grp.batchId
          ? confirmedDownloadSettings
          : null;
        const prefillOutputRoot = batchSettings?.outputRoot ?? outputRoot;
        const prefillConcurrency =
          batchSettings?.concurrency ??
          sarDownloadPolicy?.max_concurrent_items ??
          getTransferEnginePrefs().max_concurrent_tasks;
        const prefillLayout =
          batchSettings?.layout ??
          (sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct");
        const allLandsat = grp.scenes.length > 0 && grp.scenes.every(isMpcLandsatScene);
        if (allLandsat) {
          setLandsatDownloadRequest({
            sourceGeneration: sourceSwitchGenerationRef.current,
            batchContext: {
              batch_id: grp.batchId,
              created_at: new Date().toISOString(),
              aoi_name: agentWs?.aoiLabel || "",
              aoi_geojson: (agentWs?.workingGeometry as Json) ?? null,
              page_index: 0,
              page_size: RESULT_PAGE_SIZE,
              total_count: grp.ids.length,
              checked_count: grp.ids.length,
              revision: grp.revision,
              query: {},
            },
            itemIds: grp.ids,
            outputRoot: prefillOutputRoot,
            concurrency: prefillConcurrency,
            taskPolicy: sarDownloadPolicy?.mode || "default",
            isAgentSessionBatch: true,
          });
          return;
        }
        if (isBandSelectableOpticalResource(grp.resourceId)) {
          const reqRouteRev = routeGuardRef.current.getRouteRevision();
          const reqOpticalSeq = routeGuardRef.current.nextOpticalDraftSeq();
          const opticalDraft = await buildOpticalDownloadDraft({
            resourceId: grp.resourceId,
            batchId: grp.batchId,
            revision: grp.revision,
            selectionScope: "checked",
            selectedProductIds: grp.ids,
            outputRoot: prefillOutputRoot,
            concurrency: prefillConcurrency,
            layout: prefillLayout,
            targetScenes: grp.scenes,
            prefillOpticalDelivery: batchSettings?.opticalDelivery,
            aoiBboxOverride: agentWs?.workingAoi ?? null,
            aoiGeometryOverride: agentWs?.workingGeometry ?? null,
          });
          if (
            !isMountedRef.current ||
            !routeGuardRef.current.isOpticalDraftCurrent(reqRouteRev, reqOpticalSeq) ||
            effectivePageRouteRef.current !== "agent" ||
            activeAgentSessionIdRef.current !== agentSid
          ) {
            return;
          }
          setDownloadConfirmationDraft(opticalDraft);
          return;
        }
        const productTypeStr = grp.scenes[0]?.product_type?.trim().toUpperCase() || "SLC";
        const isBurst =
          grp.resourceId === "science.sentinel-1.slc-burst.v1" ||
          grp.resourceId.includes("slc-burst") ||
          productTypeStr === "SLC-BURST" ||
          productTypeStr === "BURST" ||
          (grp.scenes.length > 0 &&
            grp.scenes.every(
              (s) =>
                s.dataset?.trim().toUpperCase() === "SLC-BURST" ||
                s.product_type?.trim().toUpperCase() === "SLC-BURST" ||
                s.product_type?.trim().toUpperCase() === "BURST",
            ));
        const effectiveProductTypeStr = isBurst ? "SLC-BURST" : productTypeStr;
        const orbitApplicable = isSentinel1OrbitApplicable(grp.resourceId, effectiveProductTypeStr);
        const sarCompanionApplicable = isSentinel1Resource(grp.resourceId);
        const orbitPreference = orbitApplicable
          ? (companionStateRef.current.preciseOrbit ??
              getPreciseOrbitPreference(grp.resourceId, effectiveProductTypeStr))
          : false;
        const gacosPreference = sarCompanionApplicable ? Boolean(companionStateRef.current.gacos) : false;
        const demPreference = sarCompanionApplicable ? Boolean(companionStateRef.current.dem) : false;
        const sentinel1Slc =
          !isBurst &&
          (grp.resourceId === "science.sentinel-1.standard.v1" ||
            grp.resourceId.includes("sentinel-1")) &&
          effectiveProductTypeStr === "SLC";
        const checkedDraftAoiBbox = agentWs?.workingAoi ?? null;
        const checkedDraftAoiGeometry = agentWs?.workingGeometry ?? null;
        setDownloadConfirmationDraft(
          createDownloadAcquisitionDraft({
            sourceBatchId: grp.batchId,
            sourceBatchRevision: grp.revision,
            selectionScope: "checked",
            selectedProductIds: grp.ids,
            frozenResourceId: grp.resourceId,
            frozenAoiBbox: checkedDraftAoiBbox ? { ...checkedDraftAoiBbox } : null,
            frozenAoiGeometry: checkedDraftAoiGeometry ? structuredClone(checkedDraftAoiGeometry) : null,
            frozenSelectedScenes: [...grp.scenes],
            acquisition: {
              kind: sentinel1Slc ? "sentinel1" : isBurst ? "burst" : "generic_sar",
              frozenParameters: {
                ...(orbitApplicable
                  ? {
                      allow_companion_orbit: true,
                      download_orbit: orbitPreference,
                      allow_companion_gacos: true,
                      request_gacos: gacosPreference,
                      source_key: getOrbitPreferenceSourceKey(grp.resourceId, effectiveProductTypeStr),
                    }
                  : sarCompanionApplicable
                    ? {
                        request_gacos: gacosPreference,
                      }
                    : {}),
                ...(sarCompanionApplicable
                  ? {
                      request_dem: demPreference,
                      dem_convert_to_wgs84_ellipsoid:
                        companionStateRef.current.demConvertToWgs84Ellipsoid ??
                        true,
                      dem_export_sarscape:
                        companionStateRef.current.demExportSarscape ??
                        true,
                    }
                  : {}),
              },
            },
            destinationPrefill: prefillOutputRoot,
            layout: prefillLayout,
            taskPolicy: sarDownloadPolicy?.mode || "default",
            concurrency: prefillConcurrency,
          })
        );
        return;
      }
      setDownloadDrawerOpen(true);
      for (const grp of groups) {
        await executeDownloadTask({
          batchId: grp.batchId,
          revision: grp.revision,
          itemIds: grp.ids,
          outputRoot,
          concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
          layout: sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct",
          scope: "checked",
          overrideResourceId: grp.resourceId,
        });
      }
      return;
    }

    const selectedIds = Array.from(checkedSceneIds);
    if (selectedIds.some((id) => id.startsWith("gee-composite::") || id.startsWith("gee-scene::"))) {
      setDownloadDrawerOpen(true);
      setDownloadBusy(true);
      try {
        for (const id of selectedIds) {
          await downloadGeeResultRow(id);
        }
      } catch (cause) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: resolveTaskActionErrorText(cause, translate("mapWorkbench.desktop.actionFailed")),
        });
      } finally {
        setDownloadBusy(false);
      }
      return;
    }

    const checkedToolOpts = getWorkbenchToolOptions();
    const checkedCompletedSnap =
      lastCompletedGeodataSearchRef.current?.resourceId === activeResourceId
        ? lastCompletedGeodataSearchRef.current
        : null;
    const checkedSnapToolOpts = checkedCompletedSnap?.toolOptions ?? checkedToolOpts;
    const checkedNisarTiers: ("validated" | "provisional")[] =
      Array.isArray(checkedSnapToolOpts.nisarReleaseTiers) &&
      checkedSnapToolOpts.nisarReleaseTiers.length > 0
        ? checkedSnapToolOpts.nisarReleaseTiers
        : ["validated", "provisional"];
    let firstCheckedRow: SceneRow | undefined;
    for (const id of checkedSceneIds) {
      const candidate = sceneByIdOrKeyMap.get(id) ?? checkedScenesRef.current.get(id);
      if (candidate) {
        firstCheckedRow = candidate;
        break;
      }
    }
    const firstCheckedMeta = firstCheckedRow?.native_metadata as Record<string, unknown> | undefined;
    const checkedNisarLevel = isNisarLogicalResourceId(activeResourceId)
      ? resolveNisarProductLevel(
          (typeof firstCheckedMeta?.product_level === "string" && firstCheckedMeta.product_level.trim()) ||
            (typeof firstCheckedMeta?.product_type === "string" && firstCheckedMeta.product_type.trim()) ||
            checkedCompletedSnap?.productType ||
            checkedCompletedSnap?.toolOptions?.nisarProductLevel ||
            productType ||
            checkedToolOpts.nisarProductLevel,
        )
      : null;
    const isNisarLBandMultiRoute = Boolean(
      checkedNisarLevel &&
      !isNisarSBandResourceId(activeResourceId) &&
      (checkedNisarLevel !== "RSLC" || checkedNisarTiers.includes("validated")),
    );
    const isNisarSBandMultiRoute = Boolean(
      checkedNisarLevel && isNisarSBandResourceId(activeResourceId) && checkedNisarLevel !== "RSLC",
    );
    const dedicatedDataset =
      OPEN_GEODATA_RESOURCE_TO_DATASET[activeResourceId] ||
      (isNisarSBandMultiRoute
        ? "bhoonidhi_sband_products"
        : isNisarLBandMultiRoute
          ? "nisar_products"
          : undefined);
    const isOpticalGranule =
      activeResourceId.startsWith("science.sentinel-2.")
      || activeResourceId.includes("landsat")
      || activeResourceId.startsWith("science.hls.");
    const isGeeProvider = !isOpticalGranule && getActiveDatasetProvider(activeResourceId) === "gee";
    const isSwotL2MultiRoute = activeResourceId === "science.swot.l2-hr.hydrology.v1";
    if (isNisarLBandMultiRoute || isSwotL2MultiRoute) {
      const selectedIds = Array.from(checkedSceneIds);
      if (selectedIds.length === 0) return;
      const frozenCheckedRows = selectedIds
        .map((id) => sceneByIdOrKeyMap.get(id) ?? checkedScenesRef.current.get(id))
        .filter((scene): scene is SceneRow => Boolean(scene));
      if (frozenCheckedRows.length !== selectedIds.length) {
        setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.selectionMetadataUnavailable") });
        return;
      }
      const toolOpts = getWorkbenchToolOptions();
      void toolOpts;
      const fallbackOut =
        explicitResumedOutputRoot ||
        resolvePreferredDownloadDir({
          defaultRoot:
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath),
        });
      if (!fallbackOut) {
        pendingStorageResumeRef.current = { type: "checked" };
        setStorageRequiredPrompt(true);
        return;
      }
      const checkedSnapAoi = checkedCompletedSnap?.workingAoi ?? workingAoi ?? null;
      const checkedSnapGeom = checkedCompletedSnap?.workingGeometry ?? workingGeometry ?? null;
      const selectedSizeSum = frozenCheckedRows.reduce(
        (sum, scene) => sum + (typeof scene.file_size_remote === "number" && scene.file_size_remote > 0 ? scene.file_size_remote : 0),
        0,
      );
      setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
        sourceBatchId: `geodata-direct-${activeResourceId}`,
        sourceBatchRevision: 0,
        selectionScope: "checked",
        selectedProductIds: selectedIds,
        frozenResourceId: activeResourceId,
        frozenAoiBbox: checkedSnapAoi ? { ...checkedSnapAoi } : null,
        frozenAoiGeometry: checkedSnapGeom ? { ...(checkedSnapGeom as Record<string, unknown>) } : null,
        frozenSelectedScenes: frozenCheckedRows,
        acquisition: {
          kind: "generic_sar",
          frozenParameters: {
            asf_full_scene: true,
            dataset_label: humanPreparationTitle(activeResourceId),
            product_level: checkedNisarLevel || undefined,
            estimated_total_bytes: selectedSizeSum,
            resource_id: activeResourceId,
          },
        },
        destinationPrefill: fallbackOut,
        layout: "direct",
        taskPolicy: sarDownloadPolicy?.mode || "default",
        concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
      }));
      return;
    }
    if (dedicatedDataset || activeResourceId === "auxiliary.xyz-tiles.v1" || isGeeProvider) {
      if (isSourceSearchOnly(activeResourceId)) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: translate("mapWorkbench.desktop.enmapSearchOnlyNotice"),
        });
        return;
      }
      if (activeResourceId === "auxiliary.xyz-tiles.v1") {
        type XyzGroup = {
          provenance?: FrozenXyzSnapshot;
          periods: Map<string, WaybackPeriodSelection>;
        };
        const groups = new Map<string, XyzGroup>();
        const selectedSceneRows: SceneRow[] = [];
        const periodKeyOf = (p: WaybackPeriodSelection) => `${p.releaseNum}:${p.dateLabel}`;
        const xyzLiveMap = new Map<string, SceneRow>();
        for (const row of scenesRef.current) {
          xyzLiveMap.set(row.scene_id, row);
          if (row.product_key) xyzLiveMap.set(row.product_key, row);
        }
        for (const id of checkedSceneIds) {
          const sc = xyzLiveMap.get(id) ?? checkedScenesRef.current.get(id);
          if (sc) selectedSceneRows.push(sc);
          const rawProv = (sc?.native_metadata as Record<string, any> | undefined)?.xyz_row_provenance;
          const prov =
            rawProv && typeof rawProv === "object"
              ? (rawProv as FrozenXyzSnapshot)
              : undefined;
          const groupKey = prov
            ? JSON.stringify({ ...prov, waybackPeriods: [] })
            : "__default_xyz_group__";
          let group = groups.get(groupKey);
          if (!group) {
            group = {
              provenance: prov ? { ...prov, waybackPeriods: [] } : undefined,
              periods: new Map(),
            };
            groups.set(groupKey, group);
          }
          const p = extractWaybackPeriodFromScene(sc);
          if (p) {
            group.periods.set(periodKeyOf(p), p);
          } else if (prov && Array.isArray(prov.waybackPeriods)) {
            for (const wp of prov.waybackPeriods) {
              group.periods.set(periodKeyOf(wp), wp);
            }
          }
        }
        const reqSourceGen = sourceSwitchGenerationRef.current;
        const reqModeGen = modeSwitchGenerationRef.current;
        const groupedSnapshots: FrozenXyzSnapshot[] = [];
        const fallbackPeriods = new Map<string, WaybackPeriodSelection>();
        for (const group of groups.values()) {
          const periodsArr = Array.from(group.periods.values());
          for (const wp of periodsArr) {
            fallbackPeriods.set(periodKeyOf(wp), wp);
          }
          if (group.provenance) {
            groupedSnapshots.push({ ...group.provenance, waybackPeriods: periodsArr });
          }
        }
        if (
          sourceSwitchGenerationRef.current !== reqSourceGen ||
          modeSwitchGenerationRef.current !== reqModeGen ||
          activeResourceIdRef.current !== "auxiliary.xyz-tiles.v1"
        ) {
          return;
        }
        setDownloadBusy(true);
        try {
          const firstSnap = groupedSnapshots[0];
          const firstPeriods = firstSnap
            ? firstSnap.waybackPeriods
            : Array.from(fallbackPeriods.values());
          await handleTriggerSearch({
            forceDownload: true,
            explicitWaybackPeriods: firstPeriods.length > 0 ? firstPeriods : undefined,
            frozenXyzSnapshot: firstSnap,
            frozenXyzSnapshots: groupedSnapshots.length > 1 ? groupedSnapshots : undefined,
            frozenSelectedScenes: selectedSceneRows,
          });
        } finally {
          setDownloadBusy(false);
        }
        return;
      }
      const selectedIds = Array.from(checkedSceneIds);
      if (selectedIds.length === 0) return;
      const downloadableIds = selectedIds.filter((id) => {
        const sc = sceneByIdOrKeyMap.get(id) ?? checkedScenesRef.current.get(id);
        return (sc?.native_metadata as Record<string, unknown> | undefined)?.downloadable !== false;
      });
      const skippedOrderCount = selectedIds.length - downloadableIds.length;
      if (downloadableIds.length === 0) {
        setTaskOutcomeNotice({
          tone: "danger",
          text: translate("mapWorkbench.desktop.usgsDeclassSkippedOrderCount", { skipped: skippedOrderCount }),
        });
        return;
      }
      if (skippedOrderCount > 0) {
        setTaskOutcomeNotice({
          tone: "neutral",
          text: translate("mapWorkbench.desktop.usgsDeclassSkippedOrderCount", { skipped: skippedOrderCount }),
        });
      }
      const toolOpts = getWorkbenchToolOptions();
      const fallbackOut =
        explicitResumedOutputRoot ||
        resolvePreferredDownloadDir({
          defaultRoot:
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath),
        });
      if (!fallbackOut) {
        pendingStorageResumeRef.current = { type: "checked" };
        setStorageRequiredPrompt(true);
        return;
      }
      const liveGeodataMap = new Map<string, SceneRow>();
      for (const row of scenesRef.current) {
        liveGeodataMap.set(row.scene_id, row);
        if (row.product_key) liveGeodataMap.set(row.product_key, row);
      }
      let selectedSizeSum = 0;
      const frozenCheckedRows: SceneRow[] = [];
      const aliasMap: Record<string, string> = {};
      let hasAlias = false;
      const rawIdMap: Record<string, string> = {};
      let hasRawId = false;
      const rowGeeAssetMap: Record<string, string> = {};
      let hasRowGeeAsset = false;
      for (const id of downloadableIds) {
        const sc = sceneByIdOrKeyMap.get(id) ?? liveGeodataMap.get(id) ?? checkedScenesRef.current.get(id);
        if (sc) {
          frozenCheckedRows.push(sc);
          if (typeof sc.file_size_remote === "number" && sc.file_size_remote > 0) {
            selectedSizeSum += sc.file_size_remote;
          }
        }
        const rowMeta = sc?.native_metadata as Record<string, unknown> | undefined;
        const alias = typeof rowMeta?.dataset_alias === "string" ? rowMeta.dataset_alias.trim() : "";
        if (alias) {
          aliasMap[id] = alias;
          hasAlias = true;
        }
        const rawId = typeof rowMeta?.id === "string" ? rowMeta.id.trim() : "";
        if (rawId) {
          rawIdMap[id] = rawId;
          hasRawId = true;
        }
        const rowAsset =
          (typeof rowMeta?.gee_asset_id === "string" && rowMeta.gee_asset_id.trim()) ||
          (id.startsWith("gee-public::") ? id.slice("gee-public::".length) : "");
        if (rowAsset) {
          rowGeeAssetMap[id] = rowAsset;
          hasRowGeeAsset = true;
        }
      }
      const checkedSnapAoi = checkedCompletedSnap?.workingAoi ?? workingAoi ?? null;
      const checkedSnapGeom = checkedCompletedSnap?.workingGeometry ?? workingGeometry ?? null;
      setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
        sourceBatchId: `geodata-direct-${activeResourceId}`,
        sourceBatchRevision: 0,
        selectionScope: "checked",
        selectedProductIds: downloadableIds,
        frozenResourceId: activeResourceId,
        frozenAoiBbox: checkedSnapAoi ? { ...checkedSnapAoi } : null,
        frozenAoiGeometry: checkedSnapGeom ? { ...(checkedSnapGeom as Record<string, unknown>) } : null,
        frozenSelectedScenes: frozenCheckedRows,
        acquisition: {
          kind: "generic_sar",
          frozenParameters: {
            dedicated_geodata: true,
            dataset_label: humanPreparationTitle(activeResourceId),
            product_level: checkedNisarLevel || undefined,
            estimated_total_bytes: selectedSizeSum,
            resource_id: activeResourceId,
            frozen_geodata_snapshot: {
              ...(checkedCompletedSnap ?? {
                resourceId: activeResourceId,
                datasetProvider: getActiveDatasetProvider(activeResourceId),
                geeAssetId:
                  toolOpts.geeAssetId && toolOpts.geeAssetId !== "ALL"
                    ? toolOpts.geeAssetId
                    : undefined,
                startDate,
                endDate,
                aoiLabel,
                workingAoi: workingAoi ?? null,
                workingGeometry: workingGeometry ?? null,
                orbitDirection,
                productType,
                toolOptions: { ...toolOpts },
              }),
              datasetAliases: hasAlias ? aliasMap : undefined,
              rawItemIds: hasRawId ? rawIdMap : undefined,
              rowGeeAssets: hasRowGeeAsset ? rowGeeAssetMap : undefined,
            },
          },
        },
        destinationPrefill: fallbackOut,
        layout: "direct",
        taskPolicy: sarDownloadPolicy?.mode || "default",
        concurrency: sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
      }));
      return;
    }

    const currentView = batchFor(activeResourceId);
    if (!currentView?.batch_id || displayedBatchRef.current !== currentView.batch_id
      || activeResourceIdRef.current !== activeResourceId || (!allMatchingSelected && checkedSceneIds.size === 0)) return;
    if (allMatchingSelected) {
      const outputRoot =
        explicitResumedOutputRoot ||
        resolvePreferredDownloadDir({
          defaultRoot:
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath),
        });
      if (!outputRoot) {
        pendingStorageResumeRef.current = { type: "checked" };
        setStorageRequiredPrompt(true);
        return;
      }
      if (isBandSelectableOpticalResource(activeResourceId) && scenes.length > 0) {
        const matchedScenes = scenes.filter(
          (s) => !excludedSceneIds.has(s.scene_id) && !excludedSceneIds.has(s.product_key ?? ""),
        );
        const opticalIds = matchedScenes.map((s) => s.scene_id);
        if (opticalIds.length === 0) {
          setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.results.allMatchNoAdmissible") });
          return;
        }
        const batchSettings = confirmedDownloadSettings?.batchId === currentView.batch_id
          ? confirmedDownloadSettings
          : null;
        const targetResourceId = activeResourceId;
        const reqSourceGen = sourceSwitchGenerationRef.current;
        const reqModeGen = modeSwitchGenerationRef.current;
        const reqRouteRev = routeGuardRef.current.getRouteRevision();
        const reqOpticalSeq = routeGuardRef.current.nextOpticalDraftSeq();
        const opticalDraft = await buildOpticalDownloadDraft({
          resourceId: targetResourceId,
          batchId: currentView.batch_id,
          revision: currentView.revision ?? 0,
          selectionScope: "checked",
          selectedProductIds: opticalIds,
          outputRoot: batchSettings?.outputRoot ?? outputRoot,
          concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
          layout: batchSettings?.layout ?? (sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct"),
          targetScenes: matchedScenes,
          prefillOpticalDelivery: batchSettings?.opticalDelivery,
        });
        if (
          !isMountedRef.current ||
          !routeGuardRef.current.isOpticalDraftCurrent(reqRouteRev, reqOpticalSeq) ||
          sourceSwitchGenerationRef.current !== reqSourceGen ||
          modeSwitchGenerationRef.current !== reqModeGen ||
          activeResourceIdRef.current !== targetResourceId
        ) {
          return;
        }
        setDownloadConfirmationDraft(opticalDraft);
        return;
      }
      if (scenes.length > 0 && scenes.every(isMpcLandsatScene)) {
        const mpcIds = scenes
          .filter((s) => !excludedSceneIds.has(s.scene_id) && !excludedSceneIds.has(s.product_key ?? ""))
          .map((s) => s.scene_id);
        if (mpcIds.length === 0) {
          setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.results.allMatchNoAdmissible") });
          return;
        }
        const batchSettings = confirmedDownloadSettings?.batchId === currentView.batch_id
          ? confirmedDownloadSettings
          : null;
        setLandsatDownloadRequest({
          sourceGeneration: sourceSwitchGenerationRef.current,
          batchContext: {
            batch_id: currentView.batch_id,
            created_at: new Date().toISOString(),
            aoi_name: aoiLabel || "",
            aoi_geojson: (workingGeometry as Json) ?? null,
            page_index: 0,
            page_size: RESULT_PAGE_SIZE,
            total_count: effectiveBatchTotalCount,
            checked_count: mpcIds.length,
            revision: currentView.revision ?? 0,
            query: {},
          },
          itemIds: mpcIds,
          outputRoot: batchSettings?.outputRoot ?? outputRoot,
          concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
          taskPolicy: sarDownloadPolicy?.mode || "default",
        });
        return;
      }
      const batchId = currentView.batch_id;
      const revision = currentView.revision ?? 0;
      const generation = sourceSwitchGenerationRef.current;
      const excludedIds = Array.from(excludedSceneIds);
      const reqRouteRev = routeGuardRef.current.getRouteRevision();
      const previewReqSeq = routeGuardRef.current.nextAllMatchPreviewSeq();
      const batchSettings = confirmedDownloadSettings?.batchId === batchId
        ? confirmedDownloadSettings
        : null;
      const productTypeStr = productType?.trim().toUpperCase() || "SLC";
      const isBurst =
        activeResourceId === "science.sentinel-1.slc-burst.v1" ||
        activeResourceId.includes("slc-burst") ||
        productTypeStr === "SLC-BURST" ||
        productTypeStr === "BURST" ||
        (scenes.length > 0 &&
          scenes.every(
            (s) =>
              s.dataset?.trim().toUpperCase() === "SLC-BURST" ||
              s.product_type?.trim().toUpperCase() === "SLC-BURST" ||
              s.product_type?.trim().toUpperCase() === "BURST",
          ));
      const effectiveProductTypeStr = isBurst ? "SLC-BURST" : productTypeStr;
      const orbitApplicable = isSentinel1OrbitApplicable(activeResourceId, effectiveProductTypeStr);
      const sarCompanionApplicable = isSentinel1Resource(activeResourceId);
      const orbitPreference = orbitApplicable
        ? (companionStateRef.current.preciseOrbit ?? getPreciseOrbitPreference(activeResourceId, effectiveProductTypeStr))
        : false;
      const gacosPreference = sarCompanionApplicable
        ? Boolean(companionStateRef.current.gacos)
        : false;
      const demPreference = sarCompanionApplicable
        ? Boolean(companionStateRef.current.dem)
        : false;
      const sentinel1Slc =
        !isBurst &&
        (activeResourceId === "science.sentinel-1.standard.v1" || activeResourceId.includes("sentinel-1")) &&
        effectiveProductTypeStr === "SLC";
      const frozenResource = activeResourceId;
      const frozenBbox = workingAoi ? { ...workingAoi } : null;
      const frozenGeom = workingGeometry ? { ...(workingGeometry as Record<string, unknown>) } : null;
      const frozenSceneSnapshot = [...scenes];
      const estimatedCount = Math.max(
        1,
        (effectiveBatchTotalCount || scenes.length) - excludedIds.length,
      );
      const buildAllMatchDraft = (
        resolvedPreview: Awaited<ReturnType<typeof previewAllMatchTask>> | null,
        loadingPreview: boolean,
      ) =>
        createDownloadAcquisitionDraft({
          sourceBatchId: batchId,
          sourceBatchRevision: revision,
          selectionScope: "all_matching",
          selectedProductIds: [],
          selectedProductCount: resolvedPreview ? resolvedPreview.admissible_count : estimatedCount,
          excludedProductIds: excludedIds,
          ...(resolvedPreview ? { allMatchPreview: resolvedPreview } : {}),
          ...(loadingPreview ? { allMatchPreviewLoading: true } : {}),
          frozenResourceId: frozenResource,
          frozenAoiBbox: frozenBbox,
          frozenAoiGeometry: frozenGeom,
          frozenSelectedScenes: frozenSceneSnapshot,
          acquisition: {
            kind: sentinel1Slc ? "sentinel1" : isBurst ? "burst" : "generic_sar",
            frozenParameters: {
              ...(orbitApplicable
                ? {
                    allow_companion_orbit: true,
                    download_orbit: orbitPreference,
                    allow_companion_gacos: true,
                    request_gacos: gacosPreference,
                    source_key: getOrbitPreferenceSourceKey(frozenResource, effectiveProductTypeStr),
                  }
                : sarCompanionApplicable
                  ? {
                      request_gacos: gacosPreference,
                    }
                  : {}),
              ...(sarCompanionApplicable
                ? {
                    request_dem: demPreference,
                    dem_convert_to_wgs84_ellipsoid:
                      companionStateRef.current.demConvertToWgs84Ellipsoid ??
                      true,
                    dem_export_sarscape:
                      companionStateRef.current.demExportSarscape ??
                      true,
                  }
                : {}),
            },
          },
          destinationPrefill: batchSettings?.outputRoot ?? outputRoot,
          layout: batchSettings?.layout ?? (sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct"),
          taskPolicy: sarDownloadPolicy?.mode || "default",
          concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
        });

      const isPreviewStillCurrent = () => {
        const latest = batchFor(activeResourceIdRef.current);
        return (
          isMountedRef.current &&
          routeGuardRef.current.isAllMatchPreviewCurrent(reqRouteRev, previewReqSeq) &&
          generation === sourceSwitchGenerationRef.current &&
          displayedBatchRef.current === batchId &&
          latest?.batch_id === batchId &&
          (latest.revision ?? 0) === revision
        );
      };

      setDownloadBusy(true);
      const previewPromise = previewAllMatchTask({
        batch_id: batchId,
        expected_revision: revision,
        predicate: { version: 1 },
        excluded_item_ids: excludedIds,
      });
      const FAST_FRAME_BUDGET_MS = 16;
      const firstFrameOutcome = await Promise.race([
        previewPromise
          .then((preview) => ({ kind: "resolved" as const, preview }))
          .catch((error) => ({ kind: "rejected" as const, error })),
        new Promise<{ kind: "pending" }>((resolve) => {
          setTimeout(() => resolve({ kind: "pending" }), FAST_FRAME_BUDGET_MS);
        }),
      ]);

      if (!isPreviewStillCurrent()) {
        if (generation === sourceSwitchGenerationRef.current && displayedBatchRef.current === batchId) {
          setDownloadBusy(false);
        }
        return;
      }

      if (firstFrameOutcome.kind === "resolved") {
        setDownloadBusy(false);
        const { preview } = firstFrameOutcome;
        if (preview.admissible_count <= 0) {
          setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.results.allMatchNoAdmissible") });
          return;
        }
        setDownloadConfirmationDraft(buildAllMatchDraft(preview, false));
        return;
      }

      if (firstFrameOutcome.kind === "rejected") {
        setDownloadBusy(false);
        setTaskOutcomeNotice(createTaskOutcomeNotice(firstFrameOutcome.error));
        return;
      }

      // Large batch preview exceeded 16ms frame budget: open dialog immediately with lightweight inline loading state.
      setDownloadConfirmationDraft(buildAllMatchDraft(null, true));
      void previewPromise
        .then((preview) => {
          if (!isPreviewStillCurrent()) return;
          if (preview.admissible_count <= 0) {
            setDownloadConfirmationDraft(null);
            setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.results.allMatchNoAdmissible") });
            return;
          }
          setDownloadConfirmationDraft((prev) => {
            if (
              !prev ||
              prev.sourceBatchId !== batchId ||
              prev.sourceBatchRevision !== revision ||
              prev.selectionScope !== "all_matching"
            ) {
              return prev;
            }
            return createDownloadAcquisitionDraft({
              ...prev,
              selectedProductCount: preview.admissible_count,
              allMatchPreview: preview,
              allMatchPreviewLoading: false,
            });
          });
        })
        .catch((err) => {
          if (!isPreviewStillCurrent()) return;
          setDownloadConfirmationDraft(null);
          setTaskOutcomeNotice(createTaskOutcomeNotice(err));
        })
        .finally(() => {
          if (generation === sourceSwitchGenerationRef.current && displayedBatchRef.current === batchId) {
            setDownloadBusy(false);
          }
        });
      return;
    }
    if (checkedScenes.length !== checkedSceneIds.size) {
      setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.selectionMetadataUnavailable") });
      return;
    }

    const outputRoot =
      explicitResumedOutputRoot ||
      resolvePreferredDownloadDir({
        defaultRoot:
          nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
          nonTemporaryOutputDir(storageRootPath),
      });
    if (!outputRoot) {
      pendingStorageResumeRef.current = { type: "checked" };
      setStorageRequiredPrompt(true);
      return;
    }

    // Landsat C2 L2（MPC）勾选批量：走 LandsatDownloadConfirmation
    const landsatIds = Array.from(checkedSceneIds).filter((id) => {
      const scene = checkedSceneByIdOrKeyMap.get(id);
      return scene ? isMpcLandsatScene(scene) : false;
    });
    if (landsatIds.length > 0) {
      if (landsatIds.length !== checkedSceneIds.size) {
        setTaskOutcomeNotice({ tone: "danger", text: translate("mapWorkbench.desktop.mixedLandsat") });
        return;
      }
      const batchSettings = confirmedDownloadSettings?.batchId === currentView.batch_id
        ? confirmedDownloadSettings
        : null;
      setLandsatDownloadRequest({
        sourceGeneration: sourceSwitchGenerationRef.current,
        batchContext: {
          batch_id: currentView.batch_id,
          created_at: new Date().toISOString(),
          aoi_name: aoiLabel || "",
          aoi_geojson: (workingGeometry as Json) ?? null,
          page_index: 0,
          page_size: RESULT_PAGE_SIZE,
          total_count: effectiveBatchTotalCount,
          checked_count: landsatIds.length,
          revision: currentView.revision ?? 0,
          query: {},
        },
        itemIds: landsatIds,
        outputRoot: batchSettings?.outputRoot ?? outputRoot,
        concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
        taskPolicy: sarDownloadPolicy?.mode || "default",
      });
      return;
    }

    const batchSettings = confirmedDownloadSettings?.batchId === currentView.batch_id
      ? confirmedDownloadSettings
      : null;
    if (isBandSelectableOpticalResource(activeResourceId)) {
      const targetResourceId = activeResourceId;
      const reqSourceGen = sourceSwitchGenerationRef.current;
      const reqModeGen = modeSwitchGenerationRef.current;
      const reqRouteRev = routeGuardRef.current.getRouteRevision();
      const reqOpticalSeq = routeGuardRef.current.nextOpticalDraftSeq();
      const opticalDraft = await buildOpticalDownloadDraft({
        resourceId: targetResourceId,
        batchId: currentView.batch_id,
        revision: currentView.revision ?? 0,
        selectionScope: "checked",
        selectedProductIds: Array.from(checkedSceneIds),
        outputRoot: batchSettings?.outputRoot ?? outputRoot,
        concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
        layout: batchSettings?.layout ?? (sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct"),
        targetScenes: checkedScenes,
        prefillOpticalDelivery: batchSettings?.opticalDelivery,
      });
      if (
        !isMountedRef.current ||
        !routeGuardRef.current.isOpticalDraftCurrent(reqRouteRev, reqOpticalSeq) ||
        sourceSwitchGenerationRef.current !== reqSourceGen ||
        modeSwitchGenerationRef.current !== reqModeGen ||
        activeResourceIdRef.current !== targetResourceId
      ) {
        return;
      }
      setDownloadConfirmationDraft(opticalDraft);
      return;
    }
    const productTypeStr = productType?.trim().toUpperCase() || "SLC";
    const isBurst =
      activeResourceId === "science.sentinel-1.slc-burst.v1" ||
      activeResourceId.includes("slc-burst") ||
      productTypeStr === "SLC-BURST" ||
      productTypeStr === "BURST" ||
      (checkedScenes.length > 0 &&
        checkedScenes.every(
          (s) =>
            s.dataset?.trim().toUpperCase() === "SLC-BURST" ||
            s.product_type?.trim().toUpperCase() === "SLC-BURST" ||
            s.product_type?.trim().toUpperCase() === "BURST",
        ));
    const effectiveProductTypeStr = isBurst ? "SLC-BURST" : productTypeStr;
    const orbitApplicable = isSentinel1OrbitApplicable(activeResourceId, effectiveProductTypeStr);
    const sarCompanionApplicable = isSentinel1Resource(activeResourceId);
    const orbitPreference = orbitApplicable
      ? (companionStateRef.current.preciseOrbit ?? getPreciseOrbitPreference(activeResourceId, effectiveProductTypeStr))
      : false;
    const gacosPreference = sarCompanionApplicable
      ? Boolean(companionStateRef.current.gacos)
      : false;
    const demPreference = sarCompanionApplicable
      ? Boolean(companionStateRef.current.dem)
      : false;
    const sentinel1Slc =
      !isBurst &&
      (activeResourceId === "science.sentinel-1.standard.v1" || activeResourceId.includes("sentinel-1")) &&
      effectiveProductTypeStr === "SLC";

    setDownloadConfirmationDraft(createDownloadAcquisitionDraft({
      sourceBatchId: currentView.batch_id,
      sourceBatchRevision: currentView.revision ?? 0,
      selectionScope: "checked",
      selectedProductIds: Array.from(checkedSceneIds),
      frozenResourceId: activeResourceId,
      frozenAoiBbox: workingAoi ? { ...workingAoi } : null,
      frozenAoiGeometry: workingGeometry ? { ...(workingGeometry as Record<string, unknown>) } : null,
      frozenSelectedScenes: checkedScenes,
      acquisition: {
        kind: sentinel1Slc ? "sentinel1" : isBurst ? "burst" : "generic_sar",
        frozenParameters: {
          ...(orbitApplicable
            ? {
                allow_companion_orbit: true,
                download_orbit: orbitPreference,
                allow_companion_gacos: true,
                request_gacos: gacosPreference,
                source_key: getOrbitPreferenceSourceKey(activeResourceId, effectiveProductTypeStr),
              }
            : sarCompanionApplicable
              ? {
                  request_gacos: gacosPreference,
                }
              : {}),
          ...(sarCompanionApplicable
            ? {
                request_dem: demPreference,
                dem_convert_to_wgs84_ellipsoid:
                  companionStateRef.current.demConvertToWgs84Ellipsoid ??
                  true,
                dem_export_sarscape:
                  companionStateRef.current.demExportSarscape ??
                  true,
              }
            : {}),
        },
      },
      destinationPrefill: batchSettings?.outputRoot ?? outputRoot,
      layout: batchSettings?.layout ?? (sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct"),
      taskPolicy: sarDownloadPolicy?.mode || "default",
      concurrency: batchSettings?.concurrency ?? sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks,
    }));
  }, [sourceViews, activeResourceId, productType, allMatchingSelected, excludedSceneIds, checkedSceneIds, agentCheckedSceneIds, checkedScenes, storageRootPath, sarDownloadPolicy, aoiLabel, confirmedDownloadSettings, batchFor, loadingBatch, translate]);

  useEffect(() => {
    const pending = pendingStorageResumeRef.current;
    if (!pending) return;
    if (route === "settings" || storageRequiredPrompt) return;
    const validRoot =
      nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) || nonTemporaryOutputDir(storageRootPath);
    if (!validRoot) return;
    pendingStorageResumeRef.current = null;
    if (pending.type === "row") {
      void handleRowAction(pending.itemId, "download");
    } else if (pending.type === "dem_plan") {
      void handleTriggerSearch(pending.execOpts);
    } else {
      void handleDownloadChecked();
    }
  }, [route, storageRequiredPrompt, storageRootPath, sarDownloadPolicy, handleRowAction, handleTriggerSearch, handleDownloadChecked]);

  // 重置参数
  const handleResetParams = useCallback(() => {
    setRelativeOrbit("");
    setPath("");
    setFrame("");
    setPlatforms([]);
    setPolarizations([]);
    setBeamModes([]);
    setLookDirection(null);
    setOrbitDirection("all");
    setProductType("SLC");
    setInlineToolResult(null);
    setSearchError(null);
    setFailoverBanner(null);
    setAoiErrorResetRevision((revision) => revision + 1);
    const optSchema = SEARCH_FILTER_SCHEMA_CATALOG.schemas.find(
      (s) => s.resource_id === activeResourceId
    );
    if (optSchema) {
      setOpticalDrafts((prev) => ({
        ...prev,
        [activeResourceId]: initialSearchFilterDraft(optSchema),
      }));
    }
  }, [activeResourceId]);

  // 绑定与绘制 AOI
  const handleDrawAoi = useCallback(() => {
    setDrawMode("rect");
    setDrawActive(true);
  }, []);

  function formatAoiSaveError(resOrErr: unknown, defaultLabel = translate("mapWorkbench.desktop.saveAoiFailed")): string {
    if (!resOrErr) return defaultLabel;
    if (typeof resOrErr === "string") return resOrErr;
    const obj = resOrErr as Record<string, unknown>;
    const code = obj.code || obj.error_code;
    const context = typeof obj.context === "string" ? obj.context : obj.context ? JSON.stringify(obj.context) : "";
    if (code) {
      const codeText = String(code);
      return context
        ? translate("mapWorkbench.desktop.backendRejectedWithContext", { code: codeText, context })
        : translate("mapWorkbench.desktop.backendRejected", { code: codeText });
    }
    const formatted = formatBridgeErrorValue(resOrErr);
    // formatBridgeErrorValue still emits the zh-CN sentinel in every locale.
    if (formatted && formatted !== translateMessage("zh-CN", "mapWorkbench.desktop.uncertainBridgeResponse")) {
      return formatted;
    }
    return String(obj.message || obj.error || defaultLabel);
  }

  const handleClearAoi = useCallback(async () => {
    const selectionVersion = ++aoiSelectionVersionRef.current;
    const mutationEpoch = advanceWorkingAoiMutationEpoch();
    const isCurrent = () =>
      selectionVersion === aoiSelectionVersionRef.current &&
      mutationEpoch === captureWorkingAoiMutationEpoch();
    setAoiErrorResetRevision((revision) => revision + 1);
    try {
      const res = await clearWorkingAoi({ shouldCommit: isCurrent });
      if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
      if (res && res.ok) {
        setWorkingAoiState(null);
        setWorkingGeometry(null);
        setAoiLabel(translate("mapWorkbench.desktop.globalView"));
        setDrawActive(false);
        const preserveFrozenDownload =
          downloadConfirmationDraft?.acquisition.frozenParameters.dedicated_geodata === true &&
          downloadConfirmationDraft.frozenAoiGeometry !== undefined;
        clearManualAoiSearchState(preserveFrozenDownload);
        setSyncedAgentLayers([]);
        cancelInsarMapDisplayDebounce();
        insarMapDisplayGenRef.current += 1;
        insarMapOverlayActiveIdRef.current = null;
        requestedMapDisplayRef.current = null;
        insarMapGenTrackerRef.current.resetOverlay();
        setInsarMapOverlay(null);
        setInsarMapInspectMode("off");
        setInsarMapPixelData(null);
        setInsarMapDinsarPixelData(null);
        setInsarMapInspectError(null);
        setInsarMapCompareRefLalo(null);
        setInsarMapQueryingPixel(false);
        setInsarMapApplyingRef(false);
        setAoiErrorResetRevision((revision) => revision + 1);
      } else {
        alert(formatAoiSaveError(res, translate("mapWorkbench.desktop.clearAoiFailed")));
      }
    } catch (err: any) {
      if (!isCurrent()) return;
      alert(formatAoiSaveError(err, translate("mapWorkbench.desktop.clearAoiFailed")));
    }
  }, [clearManualAoiSearchState, downloadConfirmationDraft]);

  const handleAoiChange = useCallback(async (bbox: Bbox | null) => {
    setDrawActive(false);
    if (bbox) {
      const selectionVersion = ++aoiSelectionVersionRef.current;
      const mutationEpoch = advanceWorkingAoiMutationEpoch();
      const isCurrent = () =>
        selectionVersion === aoiSelectionVersionRef.current &&
        mutationEpoch === captureWorkingAoiMutationEpoch();
      setAoiErrorResetRevision((revision) => revision + 1);
      const label = translate("mapWorkbench.desktop.drawnRectangle");
      const polygonGeojson: Json = {
        type: "Polygon",
        coordinates: [[
          [bbox.west, bbox.south],
          [bbox.east, bbox.south],
          [bbox.east, bbox.north],
          [bbox.west, bbox.north],
          [bbox.west, bbox.south],
        ]],
      };
      try {
        const res = await setWorkingAoi(polygonGeojson, label, "manual_bbox", { shouldCommit: isCurrent });
        if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
        if (res && res.ok) {
          setWorkingAoiState(bbox);
          setWorkingGeometry(polygonGeojson as unknown as Record<string, unknown>);
          setAoiLabel(label);
          setAoiErrorResetRevision((revision) => revision + 1);
        } else {
          alert(formatAoiSaveError(res, translate("mapWorkbench.desktop.saveAoiBackendFailed")));
        }
      } catch (err: any) {
        if (!isCurrent()) return;
        alert(formatAoiSaveError(err, translate("mapWorkbench.desktop.saveDrawnAoiFailed")));
      }
    } else {
      await handleClearAoi();
    }
  }, [handleClearAoi]);

  const handlePolygonDraw = useCallback(async (ring: [number, number][]) => {
    setDrawActive(false);
    if (!ring || ring.length < 3) return;
    const selectionVersion = ++aoiSelectionVersionRef.current;
    const mutationEpoch = advanceWorkingAoiMutationEpoch();
    const isCurrent = () =>
      selectionVersion === aoiSelectionVersionRef.current &&
      mutationEpoch === captureWorkingAoiMutationEpoch();
    setAoiErrorResetRevision((revision) => revision + 1);
    const first = ring[0];
    const last = ring[ring.length - 1];
    const closedRing: [number, number][] =
      first[0] === last[0] && first[1] === last[1]
        ? ring
        : [...ring, first];

    const west = Math.min(...closedRing.map((p) => p[0]));
    const east = Math.max(...closedRing.map((p) => p[0]));
    const south = Math.min(...closedRing.map((p) => p[1]));
    const north = Math.max(...closedRing.map((p) => p[1]));

    const bbox: Bbox = { west, east, south, north, crs: "EPSG:4326" };
    const label = translate("mapWorkbench.desktop.drawnPolygon");
    const polygonGeojson: Json = {
      type: "Polygon",
      coordinates: [closedRing],
    };

    try {
      const res = await setWorkingAoi(polygonGeojson, label, "manual_polygon", { shouldCommit: isCurrent });
      if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
      if (res && res.ok) {
        setWorkingAoiState(bbox);
        setWorkingGeometry(polygonGeojson as unknown as Record<string, unknown>);
        setAoiLabel(label);
        setAoiErrorResetRevision((revision) => revision + 1);
      } else {
        alert(formatAoiSaveError(res, translate("mapWorkbench.desktop.savePolygonFailed")));
      }
    } catch (err: any) {
      if (!isCurrent()) return;
      alert(formatAoiSaveError(err, translate("mapWorkbench.desktop.savePolygonFailed")));
    }
  }, []);

  const handleSelectAdminBoundary = useCallback(async (
    boundaryGeojson: Record<string, unknown> | null,
    displayName: string,
    bboxTuple: [number, number, number, number] | null,
    options?: { fromInline?: boolean },
  ) => {
    const caller = adminModalCallerRef.current;
    adminModalCallerRef.current = "workbench";
    const activeSid = caller === "agent" ? activeAgentSessionIdRef.current : null;
    const resetInlineErrors = options?.fromInline !== true;

    if (!boundaryGeojson || !bboxTuple) {
      if (caller === "agent") {
        if (activeSid) {
          const saved = await setAgentSessionWorkspaceState(activeSid, {
            workingAoi: null,
            workingGeometry: null,
            aoiLabel: displayName,
          });
          if (activeAgentSessionIdRef.current === activeSid) {
            setAgentSessionWorkspace(saved);
          }
        } else {
          setAgentDraftWorkspace({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
        }
        return;
      }
      if (resetInlineErrors) setAoiErrorResetRevision((revision) => revision + 1);
      const selectionVersion = ++aoiSelectionVersionRef.current;
      const mutationEpoch = advanceWorkingAoiMutationEpoch();
      const isCurrent = () =>
        selectionVersion === aoiSelectionVersionRef.current &&
        mutationEpoch === captureWorkingAoiMutationEpoch();
      const res = await clearWorkingAoi({ shouldCommit: isCurrent });
      if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
      if (!res.ok) throw new Error(formatAoiSaveError(res, translate("mapWorkbench.desktop.restoreEmptyFailed")));
      setWorkingAoiState(null);
      setWorkingGeometry(null);
      setAoiLabel(displayName);
      setSearchError(null);
      setFailoverBanner(null);
      if (resetInlineErrors) setAoiErrorResetRevision((revision) => revision + 1);
      return;
    }
    if (caller === "agent") {
      const bbox: Bbox = {
        west: bboxTuple[0],
        south: bboxTuple[1],
        east: bboxTuple[2],
        north: bboxTuple[3],
        crs: "EPSG:4326",
      };
      if (activeSid) {
        const saved = await setAgentSessionWorkspaceState(activeSid, {
          workingAoi: bbox,
          workingGeometry: boundaryGeojson,
          aoiLabel: displayName,
        });
        if (activeAgentSessionIdRef.current === activeSid) {
          setAgentSessionWorkspace(saved);
          agentFocusNonceRef.current += 1;
          setAgentFocusBoundsRequest({ bbox, nonce: agentFocusNonceRef.current });
        }
      } else {
        setAgentDraftWorkspace({
          workingAoi: bbox,
          workingGeometry: boundaryGeojson,
          aoiLabel: displayName,
        });
        agentFocusNonceRef.current += 1;
        setAgentFocusBoundsRequest({ bbox, nonce: agentFocusNonceRef.current });
      }
      return;
    }
    if (resetInlineErrors) setAoiErrorResetRevision((revision) => revision + 1);
    const selectionVersion = ++aoiSelectionVersionRef.current;
    const mutationEpoch = advanceWorkingAoiMutationEpoch();
    const isCurrent = () =>
      selectionVersion === aoiSelectionVersionRef.current &&
      mutationEpoch === captureWorkingAoiMutationEpoch();
    try {
      const res = await setWorkingAoi(boundaryGeojson as unknown as Json, displayName, "administrative_boundary", { shouldCommit: isCurrent });
      if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
      if (!res.ok) throw new Error(formatAoiSaveError(res, translate("mapWorkbench.desktop.saveAdminFailed")));
      const authBbox =
        Array.isArray((res as any).bbox) && (res as any).bbox.length === 4
          ? ((res as any).bbox as [number, number, number, number])
          : bboxTuple;
      const bbox: Bbox = {
        west: authBbox[0],
        south: authBbox[1],
        east: authBbox[2],
        north: authBbox[3],
        crs: "EPSG:4326",
      };
      setWorkingAoiState(bbox);
      setWorkingGeometry(boundaryGeojson);
      setAoiLabel(displayName);
      setSearchError(null);
      setFailoverBanner(null);
      if (resetInlineErrors) setAoiErrorResetRevision((revision) => revision + 1);
      saveAoiSearchHistory({
        label: displayName,
        bbox,
        geometry: boundaryGeojson,
        authoritySource: "administrative_boundary",
      });
    } catch (err) {
      if (!isCurrent()) return;
      emitTopToast({
        text: formatAoiSaveError(err, translate("mapWorkbench.desktop.saveAdminException")),
        tone: "danger",
      });
      throw err;
    }
  }, []);

  const handlePointDraw = useCallback(async (lat: number, lng: number) => {
    setDrawActive(false);
    const delta = 0.05;
    const bbox: Bbox = {
      west: lng - delta,
      east: lng + delta,
      south: lat - delta,
      north: lat + delta,
      crs: "EPSG:4326",
    };
    await handleAoiChange(bbox);
  }, [handleAoiChange]);

  const handleAgentClearAoi = useCallback(async () => {
    setDrawActive(false);
    agentCheckedScenesRef.current.clear();
    setAgentCheckedSceneIds(new Set());
    agentLayersClearNonceRef.current += 1;
    setAgentLayersClearNonce(agentLayersClearNonceRef.current);
    const sid = activeAgentSessionIdRef.current;
    setScopedPendingHandoff((prev) => clearScopedWorkbenchHandoffForSession(prev, sid));
    if (sid) {
      agentSessionClearGenerationsRef.current.bump(sid);
      const emptyPatch: AgentSessionWorkspacePatch = {
        workingAoi: null,
        workingGeometry: null,
        aoiLabel: translate("mapWorkbench.desktop.globalView"),
        batchId: null,
        resourceId: null,
        scenes: [],
        rowStates: new Map<string, RowTaskState>(),
        batchTotalCount: 0,
        selectedSceneId: null,
        batches: [],
        activeBatchFilter: "all",
      };
      // Clear visually immediately, then serialize the backend clear behind any
      // older import so a late import cannot resurrect the cleared batch.
      const cleared = setAgentSessionWorkspaceCacheState(sid, emptyPatch);
      if (activeAgentSessionIdRef.current === sid) setAgentSessionWorkspace(cleared);
      void handoffOrchestrator
        .clear(() => setAgentSessionWorkspaceState(sid, emptyPatch))
        .catch((error) => console.warn("Clear Agent workspace failed:", error));
      return;
    }
    void handoffOrchestrator.clear(async () => {});
    setAgentDraftWorkspace({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
  }, [handoffOrchestrator]);

  const handleAgentRectDraw = useCallback(async (bbox: Bbox | null) => {
    setDrawActive(false);
    if (!bbox) {
      await handleAgentClearAoi();
      return;
    }
    const label = translate("mapWorkbench.desktop.drawnRectangle");
    const polygonGeojson = {
      type: "Polygon",
      coordinates: [[
        [bbox.west, bbox.south],
        [bbox.east, bbox.south],
        [bbox.east, bbox.north],
        [bbox.west, bbox.north],
        [bbox.west, bbox.south],
      ]],
    };
    const sid = activeAgentSessionIdRef.current;
    if (sid) {
      const saved = await setAgentSessionWorkspaceState(sid, {
        workingAoi: bbox,
        workingGeometry: polygonGeojson,
        aoiLabel: label,
      });
      if (activeAgentSessionIdRef.current === sid) setAgentSessionWorkspace(saved);
      return;
    }
    setAgentDraftWorkspace((prev) => ({
      ...prev,
      workingAoi: bbox,
      workingGeometry: polygonGeojson,
      aoiLabel: label,
    }));
  }, [handleAgentClearAoi]);

  const handleAgentPolygonDraw = useCallback(async (ring: [number, number][]) => {
    setDrawActive(false);
    if (!ring || ring.length < 3) return;
    const first = ring[0];
    const last = ring[ring.length - 1];
    const closedRing =
      first[0] === last[0] && first[1] === last[1] ? ring : [...ring, first];
    const polygonGeojson = {
      type: "Polygon",
      coordinates: [closedRing],
    };
    let west = Infinity;
    let south = Infinity;
    let east = -Infinity;
    let north = -Infinity;
    for (const [lng, lat] of closedRing) {
      if (lng < west) west = lng;
      if (lng > east) east = lng;
      if (lat < south) south = lat;
      if (lat > north) north = lat;
    }
    const bbox: Bbox = { west, south, east, north, crs: "EPSG:4326" };
    const label = translate("mapWorkbench.desktop.drawnPolygon");
    const sid = activeAgentSessionIdRef.current;
    if (sid) {
      const saved = await setAgentSessionWorkspaceState(sid, {
        workingAoi: bbox,
        workingGeometry: polygonGeojson,
        aoiLabel: label,
      });
      if (activeAgentSessionIdRef.current === sid) setAgentSessionWorkspace(saved);
      return;
    }
    setAgentDraftWorkspace((prev) => ({
      ...prev,
      workingAoi: bbox,
      workingGeometry: polygonGeojson,
      aoiLabel: label,
    }));
  }, []);

  const handleAgentPointDraw = useCallback(async (lat: number, lng: number) => {
    setDrawActive(false);
    const delta = 0.05;
    await handleAgentRectDraw({
      west: lng - delta,
      east: lng + delta,
      south: lat - delta,
      north: lat + delta,
      crs: "EPSG:4326",
    });
  }, [handleAgentRectDraw]);


  // 存储路径持久化 (严格只发 4 字段有效载荷，剥离 ok 包装字段)
  const handleSaveStoragePath = useCallback(async (newPath: string): Promise<boolean> => {
    const trimmed = newPath.trim();
    if (!trimmed) {
      emitTopToast({ text: translate("mapWorkbench.desktop.storagePathRequired"), tone: "danger" });
      return false;
    }
    if (isTemporarySystemDownloadPath(trimmed)) {
      emitTopToast({ text: TEMPORARY_DOWNLOAD_PATH_ERROR_ZH, tone: "danger" });
      return false;
    }
    try {
      const payload = buildStorageSavePayload(sarDownloadPolicy, trimmed);
      const saved = await saveSarDownloadPolicySettings(payload as any);
      if (saved && saved.ok) {
        try {
          const fresh = await getSarDownloadPolicySettings();
          if (fresh && fresh.ok && fresh.default_output_root) {
            setStorageRootPath(fresh.default_output_root);
            setSarDownloadPolicy(fresh);
          } else {
            setStorageRootPath(trimmed);
            setSarDownloadPolicy(saved);
          }
        } catch {
          setStorageRootPath(trimmed);
          setSarDownloadPolicy(saved);
        }
        return true;
      } else {
        emitTopToast({
          text: formatStorageSaveError(saved, translate("mapWorkbench.desktop.saveStorageFailed")),
          tone: "danger",
        });
        return false;
      }
    } catch (err: any) {
      emitTopToast({
        text: formatStorageSaveError(err, translate("mapWorkbench.desktop.changeStorageFailed")),
        tone: "danger",
      });
      return false;
    }
  }, [sarDownloadPolicy]);

  const pickAndSaveStoragePath = useCallback(async (): Promise<string | null> => {
    try {
      const picked = await pickDirectory(translate("mapWorkbench.desktop.chooseStorageRoot"));
      if (picked && picked.ok && picked.path) {
        const cleanPicked = picked.path.trim();
        if (isTemporarySystemDownloadPath(cleanPicked)) {
          emitTopToast({ text: TEMPORARY_DOWNLOAD_PATH_ERROR_ZH, tone: "danger" });
          return null;
        }
        setStoragePickingBusy(true);
        const payload = buildStorageSavePayload(sarDownloadPolicy, cleanPicked);
        const saved = await saveSarDownloadPolicySettings(payload as any);
        if (saved && saved.ok) {
          setStorageRootPath(cleanPicked);
          setSarDownloadPolicy(saved);
          emitTopToast({ text: translate("settings.storage.saved"), tone: "success" });
          return cleanPicked;
        } else {
          emitTopToast({
            text: formatStorageSaveError(saved, translate("mapWorkbench.desktop.saveStorageFailed")),
            tone: "danger",
          });
          return null;
        }
      }
      return null;
    } catch (err: any) {
      emitTopToast({
        text: formatStorageSaveError(err, translate("mapWorkbench.desktop.changeStorageFailed")),
        tone: "danger",
      });
      return null;
    } finally {
      setStoragePickingBusy(false);
    }
  }, [sarDownloadPolicy, translate]);

  const handlePickStoragePath = useCallback(async (): Promise<boolean> => {
    const pickedPath = await pickAndSaveStoragePath();
    return Boolean(pickedPath);
  }, [pickAndSaveStoragePath]);

  const handleSaveDemConcurrency = useCallback(async (newVal: number): Promise<boolean> => {
    setSavingConcurrency(true);
    try {
      const [freshDem, freshPolicy] = await Promise.all([
        getDemTaskSettings().catch(() => null),
        getSarDownloadPolicySettings().catch(() => null),
      ]);
      const effectivePolicy =
        freshPolicy && (freshPolicy as any).ok
          ? (freshPolicy as SarDownloadPolicySettings)
          : sarDownloadPolicy;
      const sarPayload = {
        mode: effectivePolicy?.mode || "manual",
        organize_by_product: effectivePolicy?.organize_by_product ?? false,
        default_output_root: effectivePolicy?.default_output_root ?? storageRootPath ?? "",
        max_concurrent_items: newVal,
      };
      const [demRes, sarRes] = await Promise.all([
        freshDem && (freshDem as any).ok && (freshDem as any).max_concurrent_tasks === newVal
          ? Promise.resolve(freshDem)
          : saveDemTaskSettings({ max_concurrent_tasks: newVal }),
        effectivePolicy && effectivePolicy.max_concurrent_items === newVal
          ? Promise.resolve(effectivePolicy)
          : saveSarDownloadPolicySettings(sarPayload as any),
      ]);
      const sarOk = Boolean(sarRes && (sarRes as any).ok !== false);
      if (sarOk && sarRes) {
        setSarDownloadPolicy(sarRes as any);
      }
      if (demRes && demRes.ok && sarOk) {
        setDemConcurrency(newVal);
        return true;
      }
      return false;
    } catch {
      return false;
    } finally {
      setSavingConcurrency(false);
    }
  }, [sarDownloadPolicy, storageRootPath]);

  const refreshCreds = useCallback(() => {
    void getCredentialStatus().then(setCreds).catch(() => {});
  }, []);

  // Agent 占位安全回调 (切片 1 & 2 中 Agent 尚未接入，严禁假数据流入)
  const handleApplySpatialArtifact = useCallback(async (_artifact: AgentSpatialArtifact) => {}, []);
  const handleOneClickPipelineExecute = useCallback(async (_artifact: AgentSpatialArtifact) => {}, []);

  // 勾选管理
  const handleToggleCheckScene = useCallback((sceneId: string) => {
    if (effectivePageRouteRef.current === "agent") {
      const sid = activeAgentSessionIdRef.current;
      if (!sid) return;
      const ws = peekAgentSessionWorkspaceState(sid);
      const owner = findAgentSceneBatchOwner(ws, sceneId);
      if (!owner) return;
      if (!isRowSelectable(ws?.rowStates?.get(sceneId), owner.scene)) return;
      agentCheckedScenesRef.current.set(sceneId, owner.scene);
      setAgentCheckedSceneIds((prev) => {
        const next = new Set(prev);
        if (next.has(sceneId)) {
          next.delete(sceneId);
          agentCheckedScenesRef.current.delete(sceneId);
        } else {
          next.add(sceneId);
        }
        const ownerBatchIds = new Set(
          (ws?.batches?.find((b) => b.batchId === owner.batchId)?.scenes ?? [owner.scene]).map(
            (s) => s.scene_id
          )
        );
        const batchChecked = Array.from(next).filter((id) => ownerBatchIds.has(id));
        setResultBatchCheckedIds(agentBatchViewKey(sid, owner.batchId), batchChecked);
        return next;
      });
      return;
    }
    const batch = batchFor(activeResourceIdRef.current);
    const hasActiveBatch = Boolean(batch && displayedBatchRef.current === batch.batch_id);
    if (!hasActiveBatch && !nonBatchScenesActiveRef.current) return;
    const scene = scenesRef.current.find((candidate) => candidate.scene_id === sceneId);
    if (!scene) return;
    if ((scene.native_metadata as Record<string, unknown> | undefined)?.downloadable === false) {
      return;
    }
    if (hasActiveBatch && allMatchingSelectedRef.current) {
      setExcludedSceneIds((prev) => toggleRowInAllMatch(prev, sceneId));
      return;
    }
    setCheckedSceneIds((prev) => {
      const next = new Set(prev);
      if (next.has(sceneId)) {
        next.delete(sceneId);
        checkedScenesRef.current.delete(sceneId);
      } else {
        next.add(sceneId);
        checkedScenesRef.current.set(sceneId, scene);
      }
      syncWaybackPeriodsFromChecked(next, scenesRef.current);
      if (displayedBatchRef.current) {
        setResultBatchCheckedIds(
          workbenchBatchViewKey(displayedBatchRef.current),
          Array.from(next),
        );
      }
      return next;
    });
  }, [batchFor, syncWaybackPeriodsFromChecked]);

  const handleToggleSelectCurrentPage = useCallback((pageSceneIds: string[]) => {
    const batch = batchFor(activeResourceIdRef.current);
    const hasActiveBatch = Boolean(batch && displayedBatchRef.current === batch.batch_id);
    if ((!hasActiveBatch && !nonBatchScenesActiveRef.current) || pageSceneIds.length === 0) return;
    if (hasActiveBatch && allMatchingSelected) {
      setExcludedSceneIds((previous) => togglePageInAllMatch(previous, pageSceneIds));
      return;
    }
    const pageSet = new Set(pageSceneIds);
    const selectablePageIds: string[] = [];
    for (const scene of scenes) {
      if (
        pageSet.has(scene.scene_id) &&
        isRowSelectable(rowStates.get(scene.scene_id), scene)
      ) {
        selectablePageIds.push(scene.scene_id);
      }
    }
    if (selectablePageIds.length === 0) return;
    const sceneMap = new Map(scenes.map((sc) => [sc.scene_id, sc]));
    setCheckedSceneIds((previous) => {
      const next = togglePageSelection(previous, selectablePageIds);
      for (const id of selectablePageIds) {
        if (next.has(id)) {
          const sc = sceneMap.get(id);
          if (sc) checkedScenesRef.current.set(id, sc);
        } else {
          checkedScenesRef.current.delete(id);
        }
      }
      syncWaybackPeriodsFromChecked(next, scenes);
      if (displayedBatchRef.current) {
        setResultBatchCheckedIds(
          workbenchBatchViewKey(displayedBatchRef.current),
          Array.from(next),
        );
      }
      return next;
    });
  }, [batchFor, allMatchingSelected, scenes, rowStates, syncWaybackPeriodsFromChecked]);

  const handleToggleSelectAllMatching = useCallback(() => {
    const batch = batchFor(activeResourceIdRef.current);
    if (!batch || displayedBatchRef.current !== batch.batch_id) return;
    setAllMatchingSelected((previous) => {
      const next = !previous;
      setExcludedSceneIds(new Set());
      if (next) {
        checkedScenesRef.current.clear();
        setCheckedSceneIds(new Set());
      }
      return next;
    });
  }, [batchFor]);

  const handleToggleCheckAll = useCallback(() => {
    if (effectivePageRouteRef.current === "agent") {
      const sid = activeAgentSessionIdRef.current;
      if (!sid) return;
      const ws = peekAgentSessionWorkspaceState(sid);
      const activeScenes = ws?.scenes ?? [];
      const activeRowStates = ws?.rowStates ?? new Map<string, RowTaskState>();
      const selectable = selectableIds(activeScenes, activeRowStates);
      const selectableSet = new Set(selectable);
      const sceneMap = new Map(activeScenes.map((sc) => [sc.scene_id, sc]));
      setAgentCheckedSceneIds((previous) => {
        const next = new Set(previous);
        const allSelected = selectable.length > 0 && selectable.every((id) => previous.has(id));
        for (const id of selectable) {
          if (allSelected) {
            next.delete(id);
            agentCheckedScenesRef.current.delete(id);
          } else {
            next.add(id);
            const sc = sceneMap.get(id);
            if (sc && selectableSet.has(id)) agentCheckedScenesRef.current.set(id, sc);
          }
        }
        for (const b of ws?.batches ?? []) {
          const bIds = new Set(b.scenes.map((sc) => sc.scene_id));
          const bChecked = Array.from(next).filter((id) => bIds.has(id));
          setResultBatchCheckedIds(agentBatchViewKey(sid, b.batchId), bChecked);
        }
        return next;
      });
      return;
    }
    const batch = batchFor(activeResourceIdRef.current);
    const hasActiveBatch = Boolean(batch && displayedBatchRef.current === batch.batch_id);
    if (!hasActiveBatch && !nonBatchScenesActiveRef.current) return;
    if (hasActiveBatch && allMatchingSelected) {
      setAllMatchingSelected(false);
      setExcludedSceneIds(new Set());
      checkedScenesRef.current.clear();
      setCheckedSceneIds(new Set());
      if (displayedBatchRef.current) {
        setResultBatchCheckedIds(workbenchBatchViewKey(displayedBatchRef.current), []);
      }
      return;
    }
    const selectable = selectableIds(scenes, rowStates);
    const sceneMap = new Map(scenes.map((sc) => [sc.scene_id, sc]));
    setCheckedSceneIds((previous) => {
      const next = new Set(previous);
      const allSelected = selectable.length > 0 && selectable.every((id) => previous.has(id));
      for (const id of selectable) {
        if (allSelected) {
          next.delete(id);
          checkedScenesRef.current.delete(id);
        } else {
          next.add(id);
          const sc = sceneMap.get(id);
          if (sc) checkedScenesRef.current.set(id, sc);
        }
      }
      syncWaybackPeriodsFromChecked(next, scenes);
      if (displayedBatchRef.current) {
        setResultBatchCheckedIds(
          workbenchBatchViewKey(displayedBatchRef.current),
          Array.from(next),
        );
      }
      return next;
    });
  }, [scenes, rowStates, batchFor, allMatchingSelected, syncWaybackPeriodsFromChecked]);

  const c1TasksById = useMemo(() => {
    const map = new Map<string, ApplicationTask>();
    for (const t of c1Tasks) {
      map.set(t.task_id, t);
    }
    return map;
  }, [c1Tasks]);

  const groupedC1Tasks = useMemo(() => groupOrbitCompanionTasks(c1Tasks), [c1Tasks]);

  const activeDownloadCount = useMemo(() => {
    return groupedC1Tasks.filter((group) => {
      const status = effectiveGroupStatus(group);
      return status === "running" || status === "queued";
    }).length;
  }, [groupedC1Tasks]);

  const activeSourceView = useMemo(() => {
    return sourceViews.find((v) => v.resource_id === activeResourceId) || null;
  }, [sourceViews, activeResourceId]);
  const effectiveBatchTotalCount = batchTotalCount ?? activeSourceView?.item_count ?? scenes.length;

  // #22 B slice 5: only the delivery of the batch shown counts.
  const activeDelivery = useMemo(() => {
    const shownBatchId = loadingBatch?.resourceId === activeResourceId
      ? loadingBatch.batchId
      : activeSourceView?.batch_id;
    return batchDelivery && batchDelivery.batchId === shownBatchId ? batchDelivery : null;
  }, [batchDelivery, loadingBatch, activeResourceId, activeSourceView]);
  const deliveryLoading = activeDelivery?.state === "loading";

  const handleLoadMore = useCallback(async () => {
    const resourceId = activeResourceId;
    const view = batchFor(resourceId);
    const expectedLength = scenes.length;
    // A loading batch keeps growing past the count of its last page read;
    // its last, partly arrived page is read again to fill it.
    if (
      !view?.batch_id || displayedBatchRef.current !== view.batch_id ||
      activeResourceIdRef.current !== resourceId ||
      loadMoreInFlightRef.current ||
      (!deliveryLoading && expectedLength >= effectiveBatchTotalCount) ||
      (deliveryLoading && pageWaitingAtRef.current !== null)
    ) return;

    const batchId = view.batch_id;
    const revision = view.revision ?? 0;
    const pageIndex = Math.floor(expectedLength / RESULT_PAGE_SIZE);
    const pageStart = pageIndex * RESULT_PAGE_SIZE;
    const requestGeneration = ++loadMoreGenerationRef.current;
    const isCurrentRequest = () =>
      loadMoreGenerationRef.current === requestGeneration && activeResourceIdRef.current === resourceId;
    loadMoreInFlightRef.current = true;
    setLoadingMore(true);
    setLoadMoreError(null);
    try {
      const refreshed = deliveryLoading
        ? await readBatchPrefix(batchId, revision, (pageIndex + 1) * RESULT_PAGE_SIZE)
        : null;
      const page = refreshed?.first ?? await getBatchPage(batchId, revision, pageIndex, RESULT_PAGE_SIZE);
      if (!isCurrentRequest()) return;
      const latestView = batchFor(resourceId);
      if (!latestView || latestView.batch_id !== batchId || latestView.revision !== revision) return;

      if (!refreshed && pageStart + page.scenes.length <= expectedLength && page.total_count > expectedLength) {
        setLoadMoreError(translate("mapWorkbench.desktop.loadMoreFailed"));
        return;
      }
      const rowGeneration = ++rowRefreshGenerationRef.current;
      setScenes((previous) => {
        if (!isCurrentRequest() || previous.length !== expectedLength) return previous;
        if (refreshed) return refreshed.scenes;
        const kept = previous.slice(0, pageStart);
        const keptIds = new Set(kept.map((scene) => scene.scene_id));
        return [...kept, ...page.scenes.filter((scene) => !keptIds.has(scene.scene_id))];
      });
      setRowStates((previous) => {
        if (!isCurrentRequest() || rowGeneration !== rowRefreshGenerationRef.current) return previous;
        const next = new Map(previous);
        for (const row of refreshed?.rows ?? page.rows) next.set(row.item_id, row);
        return next;
      });
      if (workbenchMultiBatchesRef.current.length >= 2) {
        setWorkbenchMultiBatches((prevList) => {
          const nextList = prevList.map((b) => {
            if (b.batchId !== batchId) return b;
            const keptIds = new Set(b.scenes.map((sc) => sc.scene_id));
            const mergedScenes = [...b.scenes, ...page.scenes.filter((sc) => !keptIds.has(sc.scene_id))];
            const mergedRows = new Map(b.rowStates);
            for (const row of refreshed?.rows ?? page.rows) mergedRows.set(row.item_id, row);
            return {
              ...b,
              scenes: mergedScenes,
              rowStates: mergedRows,
              totalCount: Math.max(page.total_count, mergedScenes.length),
            };
          });
          workbenchMultiBatchesRef.current = nextList;
          return nextList;
        });
      }
      setBatchTotalCount(page.total_count);
      setBatchDelivery((previous) => {
        const fromPage = deliveryFromPage(page);
        // Live progress may already know more than this page read.
        if (previous?.batchId === fromPage.batchId && previous.state === "loading" && fromPage.state === "loading") {
          return {
            ...fromPage,
            loadedCount: Math.max(previous.loadedCount, fromPage.loadedCount),
            remoteTotal: fromPage.remoteTotal ?? previous.remoteTotal,
          };
        }
        return fromPage;
      });
      if (page.state === "loading" && (refreshed?.scenes.length ?? pageStart + page.scenes.length) <= expectedLength) {
        // Nothing new has arrived for this page yet: wait for progress.
        setPageWaitingAt(page.loaded_count ?? page.total_count);
      }
    } catch (err) {
      if (!isCurrentRequest()) return;
      const code = (err as { code?: unknown } | null)?.code;
      if (code === "V3_STORE_BATCH_PAGE_NOT_YET_LOADED") {
        // The page has not arrived: show it loading and read it again once
        // more rows have arrived.
        setPageWaitingAt(expectedLength);
      } else {
        setLoadMoreError(translate("mapWorkbench.desktop.loadMoreFailed"));
      }
    } finally {
      if (isCurrentRequest()) {
        loadMoreInFlightRef.current = false;
        setLoadingMore(false);
      }
    }
  }, [activeResourceId, scenes.length, effectiveBatchTotalCount, deliveryLoading, batchFor, readBatchPrefix]);

  const handleLoadAll = useCallback(async () => {
    const resourceId = activeResourceId;
    const view = batchFor(resourceId);
    const expectedLength = scenes.length;
    if (
      !view?.batch_id ||
      displayedBatchRef.current !== view.batch_id ||
      activeResourceIdRef.current !== resourceId ||
      loadMoreInFlightRef.current ||
      deliveryLoading ||
      expectedLength >= effectiveBatchTotalCount
    ) {
      return;
    }

    const batchId = view.batch_id;
    const revision = view.revision ?? 0;
    const targetLimit = Math.min(effectiveBatchTotalCount, SEARCH_RESULT_CEILING);
    const requestGeneration = ++loadMoreGenerationRef.current;
    const isCurrentRequest = () =>
      loadMoreGenerationRef.current === requestGeneration && activeResourceIdRef.current === resourceId;

    loadMoreInFlightRef.current = true;
    setLoadingMore(true);
    setLoadMoreError(null);
    try {
      let nextOffset = expectedLength;
      while (nextOffset < targetLimit) {
        const pageIndex = Math.floor(nextOffset / RESULT_PAGE_SIZE);
        const page = await getBatchPage(batchId, revision, pageIndex, RESULT_PAGE_SIZE);
        if (!isCurrentRequest()) return;
        const latestView = batchFor(resourceId);
        if (!latestView || latestView.batch_id !== batchId || latestView.revision !== revision) return;

        const rowGeneration = ++rowRefreshGenerationRef.current;
        setScenes((previous) => {
          if (!isCurrentRequest()) return previous;
          const keptIds = new Set(previous.map((scene) => scene.scene_id));
          return [...previous, ...page.scenes.filter((scene) => !keptIds.has(scene.scene_id))];
        });
        setRowStates((previous) => {
          if (!isCurrentRequest() || rowGeneration !== rowRefreshGenerationRef.current) return previous;
          const next = new Map(previous);
          for (const row of page.rows) next.set(row.item_id, row);
          return next;
        });
        if (workbenchMultiBatchesRef.current.length >= 2) {
          setWorkbenchMultiBatches((prevList) => {
            const nextList = prevList.map((b) => {
              if (b.batchId !== batchId) return b;
              const keptIds = new Set(b.scenes.map((sc) => sc.scene_id));
              const mergedScenes = [...b.scenes, ...page.scenes.filter((sc) => !keptIds.has(sc.scene_id))];
              const mergedRows = new Map(b.rowStates);
              for (const row of page.rows) mergedRows.set(row.item_id, row);
              return {
                ...b,
                scenes: mergedScenes,
                rowStates: mergedRows,
                totalCount: Math.max(page.total_count, mergedScenes.length),
              };
            });
            workbenchMultiBatchesRef.current = nextList;
            return nextList;
          });
        }
        setBatchTotalCount(page.total_count);
        setBatchDelivery(deliveryFromPage(page));

        const pageEnd = pageIndex * RESULT_PAGE_SIZE + page.scenes.length;
        const cap = Math.min(page.total_count, SEARCH_RESULT_CEILING);
        if (pageEnd >= cap) break;
        if (pageEnd <= nextOffset) {
          setLoadMoreError(translate("mapWorkbench.desktop.loadMoreFailed"));
          break;
        }
        nextOffset = pageEnd;
      }
    } catch {
      if (!isCurrentRequest()) return;
      setLoadMoreError(translate("mapWorkbench.desktop.loadMoreFailed"));
    } finally {
      if (isCurrentRequest()) {
        loadMoreInFlightRef.current = false;
        setLoadingMore(false);
      }
    }
  }, [activeResourceId, scenes.length, effectiveBatchTotalCount, deliveryLoading, batchFor]);

  const handleCancelSearch = useCallback(async () => {
    const requestId = activeSearchIdRef.current;
    if (!requestId) {
      searchRunTokenRef.current += 1;
      activeSearchOwnerRef.current = 0;
      pollerRef.current?.stopSearch();
      loadingBatchRef.current = null;
      setLoadingBatch(null);
      setSearching(false);
      setLoadingMore(false);
      const stoppedMsg = "已中止当前检索";
      setInlineToolResult({ ok: false, message: stoppedMsg });
      setTaskOutcomeNotice({ tone: "neutral", text: stoppedMsg });
      return;
    }
    setCancellingSearch(true);
    try {
      await cancelCatalogSearch(requestId);
    } catch (err) {
      setTaskOutcomeNotice({
        tone: "danger",
        text: explainActionError(err, translate("mapWorkbench.desktop.actionFailed")),
      });
    } finally {
      setCancellingSearch(false);
    }
  }, []);

  const [activeSessionTitle, setActiveSessionTitle] = useState<string | null>(null);

  // 真实导航历史栈（追踪 route + sessionId + settingsCategory，支持顶栏后退/前进与 Alt+←/→）
  const navStackRef = useRef<
    Array<{ route: ShellRoute; sessionId: string | null; settingsCategory: SettingsCategory | undefined }>
  >([
    {
      route,
      sessionId: agentOpenSessionId ?? null,
      settingsCategory,
    },
  ]);
  const [navStackIndex, setNavStackIndex] = useState(0);
  const [navStackLen, setNavStackLen] = useState(1);
  const isRestoringNavRef = useRef(false);

  useEffect(() => {
    const currentSessionId = agentOpenSessionId ?? null;
    if (isRestoringNavRef.current) {
      isRestoringNavRef.current = false;
      return;
    }
    const stack = navStackRef.current;
    const head = stack[navStackIndex];
    if (
      head &&
      head.route === route &&
      head.sessionId === currentSessionId &&
      head.settingsCategory === settingsCategory
    ) {
      return;
    }
    const nextStack = stack.slice(0, navStackIndex + 1);
    nextStack.push({ route, sessionId: currentSessionId, settingsCategory });
    if (nextStack.length > 40) nextStack.shift();
    navStackRef.current = nextStack;
    setNavStackIndex(nextStack.length - 1);
    setNavStackLen(nextStack.length);
  }, [route, agentOpenSessionId, settingsCategory, navStackIndex]);

  const canGoBack = navStackIndex > 0;
  const canGoForward = navStackIndex < navStackLen - 1;

  const handleNavBack = useCallback(() => {
    if (navStackIndex <= 0) return;
    const targetIdx = navStackIndex - 1;
    const entry = navStackRef.current[targetIdx];
    if (!entry) return;
    isRestoringNavRef.current = true;
    setNavStackIndex(targetIdx);
    setSettingsCategory(entry.settingsCategory);
    setAgentOpenSessionId(entry.sessionId);
    if (entry.sessionId) {
      agentSessionMemory.remember(entry.sessionId);
      setHasActiveAgentSession(true);
    } else {
      setHasActiveAgentSession(false);
    }
    navigate(entry.route);
  }, [navStackIndex, navigate, setAgentOpenSessionId, agentSessionMemory, setHasActiveAgentSession]);

  const handleNavForward = useCallback(() => {
    if (navStackIndex >= navStackRef.current.length - 1) return;
    const targetIdx = navStackIndex + 1;
    const entry = navStackRef.current[targetIdx];
    if (!entry) return;
    isRestoringNavRef.current = true;
    setNavStackIndex(targetIdx);
    setSettingsCategory(entry.settingsCategory);
    setAgentOpenSessionId(entry.sessionId);
    if (entry.sessionId) {
      agentSessionMemory.remember(entry.sessionId);
      setHasActiveAgentSession(true);
    } else {
      setHasActiveAgentSession(false);
    }
    navigate(entry.route);
  }, [navStackIndex, navigate, setAgentOpenSessionId, agentSessionMemory, setHasActiveAgentSession]);

  // 全局真实快捷键绑定：Ctrl+B 侧栏、Ctrl+N 新会话、Ctrl+, 设置、Ctrl+1..5 切换工作台、Alt+←/→ 前进后退、Ctrl+Alt+Shift+O 重播欢迎引导页
  useEffect(() => {
    const onGlobalShortcut = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.altKey && e.shiftKey && e.key.toLowerCase() === "o") {
        e.preventDefault();
        setWelcomeOnboardingOpen(true);
        return;
      }
      if (e.altKey && !e.ctrlKey && !e.metaKey) {
        if (e.key === "ArrowLeft") {
          e.preventDefault();
          handleNavBack();
          return;
        }
        if (e.key === "ArrowRight") {
          e.preventDefault();
          handleNavForward();
          return;
        }
      }
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      const key = e.key.toLowerCase();
      if (key === "b") {
        e.preventDefault();
        toggleSidebarExpanded();
      } else if (key === "n") {
        e.preventDefault();
        handleStartNewChat();
        navigate("agent");
      } else if (key === ",") {
        e.preventDefault();
        navigate("settings");
      } else if (key === "1") {
        e.preventDefault();
        handleRailNavigate("agent");
      } else if (key === "2") {
        e.preventDefault();
        handleRailNavigate("workbench");
      } else if (key === "3") {
        e.preventDefault();
        handleRailNavigate("downloads");
      } else if (key === "4") {
        e.preventDefault();
        handleRailNavigate("history");
      } else if (key === "5") {
        e.preventDefault();
        handleRailNavigate("plugins");
      } else if (key === "6") {
        e.preventDefault();
        handleRailNavigate("insar");
      }
    };
    window.addEventListener("keydown", onGlobalShortcut);
    return () => window.removeEventListener("keydown", onGlobalShortcut);
  }, [
    handleNavBack,
    handleNavForward,
    toggleSidebarExpanded,
    handleStartNewChat,
    navigate,
    handleRailNavigate,
  ]);

  const effectivePageRoute: ShellRoute =
    route === "settings" ? lastNonSettingsRouteRef.current || "agent" : route;
  effectivePageRouteRef.current = effectivePageRoute;

  const prevWorkbenchRouteSyncRef = useRef<ShellRoute>(route);
  useEffect(() => {
    const prev = prevWorkbenchRouteSyncRef.current;
    prevWorkbenchRouteSyncRef.current = route;
    if (prev === "workbench" || route !== "workbench") return;

    let cancelled = false;
    const resourceId = activeResourceIdRef.current;
    const loadView = async (batch: { batch_id: string; revision: number }, sourceViewRevision: number) => {
      const generation = sourceSwitchGenerationRef.current;
      const searchGeneration = searchRunTokenRef.current;
      const page = await getBatchPage(batch.batch_id, batch.revision, 0, RESULT_PAGE_SIZE);
      if (
        cancelled ||
        generation !== sourceSwitchGenerationRef.current ||
        searchGeneration !== searchRunTokenRef.current ||
        sourceViewRevision !== sourceViewReadRevisionRef.current ||
        activeResourceIdRef.current !== resourceId
      ) {
        return;
      }
      const latest = batchFor(resourceId);
      if (!latest || latest.batch_id !== batch.batch_id || latest.revision !== batch.revision) return;
      applyFirstBatchPage(page);
    };

    void (async () => {
      if (settlementActiveReqRef.current) return;
      const searchGeneration = searchRunTokenRef.current;
      const sourceViewRevision = ++sourceViewReadRevisionRef.current;
      try {
        const rawViews = await getSourceViews({ fresh: true });
        if (
          cancelled ||
          activeResourceIdRef.current !== resourceId ||
          searchGeneration !== searchRunTokenRef.current ||
          sourceViewRevision !== sourceViewReadRevisionRef.current
        ) return;
        const previousBatch = batchFor(resourceId);
        const rawFilteredViews = filterVisibleSourceViews(rawViews);
        const adopted = syncedAgentWorkbenchBatchRef.current;
        const preserveAdoptedInViews =
          adopted !== null &&
          !(searchingRef.current && activeResourceIdRef.current === adopted.resourceId);
        const views = preserveAdoptedInViews
          ? [
              ...rawFilteredViews.filter((view) => view.resource_id !== adopted.resourceId),
              adopted.view,
            ]
          : rawFilteredViews;
        const nextView = views.find((view) => view.resource_id === resourceId);
        sourceViewsRef.current = views;
        setSourceViews(views);

        // A running search owns the live batch. Re-reading source_views here
        // still refreshes its metadata, but must never replace that live batch
        // with the previous frozen snapshot. Direct (non-batch) geodata rows
        // and explicitly adopted Agent batches have no manual source-view override either.
        if (
          searchingRef.current ||
          activeSearchIdRef.current ||
          nonBatchScenesActiveRef.current ||
          (preserveAdoptedInViews &&
            adopted.resourceId === resourceId &&
            displayedBatchRef.current === adopted.view.batch_id)
        ) return;
        const nextBatch = nextView?.batch_id
          ? { batch_id: nextView.batch_id, revision: nextView.revision ?? 0 }
          : null;
        if (!nextBatch) return;
        const sourceViewChanged =
          !previousBatch ||
          previousBatch.batch_id !== nextBatch.batch_id ||
          previousBatch.revision !== nextBatch.revision;
        const displayedBatchMissing = displayedBatchRef.current !== nextBatch.batch_id;
        if (!sourceViewChanged && !displayedBatchMissing && scenesRef.current.length > 0) return;
        await loadView(nextBatch, sourceViewRevision);
      } catch {
        if (
          cancelled ||
          activeResourceIdRef.current !== resourceId ||
          searchGeneration !== searchRunTokenRef.current ||
          sourceViewRevision !== sourceViewReadRevisionRef.current ||
          searchingRef.current ||
          Boolean(activeSearchIdRef.current)
        ) return;
        const current = batchFor(resourceId);
        if (!current?.batch_id || nonBatchScenesActiveRef.current) return;
        if (displayedBatchRef.current === current.batch_id && scenesRef.current.length > 0) return;
        await loadView(current, sourceViewRevision).catch(() => {});
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [route, batchFor, applyFirstBatchPage, filterVisibleSourceViews]);

  // 彻底隔离对话（草稿与已有会话）与地图工作台：仅允许通过单向上图显式同步。
  // `hasActiveAgentSession` 在新对话点击的同一渲染立即为 false；工作区还按
  // sessionId 二次核对，避免会话切换异步水合返回前短暂显示上一会话图层。
  const agentIsIsolated = hasActiveAgentSession && activeAgentSessionId !== null;
  const agentWorkspaceForActiveSession =
    agentIsIsolated && agentSessionWorkspace?.sessionId === activeAgentSessionId
      ? agentSessionWorkspace
      : null;
  const agentEffectiveAoi = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.workingAoi ?? null)
    : agentDraftWorkspace.workingAoi;
  const agentEffectiveGeometry = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.workingGeometry ?? null)
    : agentDraftWorkspace.workingGeometry;
  const agentEffectiveAoiLabel = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.aoiLabel ?? "")
    : agentDraftWorkspace.aoiLabel;
  const agentEffectiveScenes = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.scenes ?? [])
    : (agentDraftWorkspace.scenes ?? []);
  const agentEffectiveRowStates = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.rowStates ?? new Map<string, RowTaskState>())
    : new Map<string, RowTaskState>();
  const agentEffectiveBatchId = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.batchId ?? null)
    : (agentDraftWorkspace.sourceBatchId?.trim() || null);
  const agentEffectiveSourceId = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.resourceId ?? null)
    : (agentDraftWorkspace.resourceId ?? null);
  const agentEffectiveBatchTotalCount = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.batchTotalCount ?? agentEffectiveScenes.length)
    : (agentDraftWorkspace.batchTotalCount ?? agentEffectiveScenes.length);
  const agentEffectiveSelectedSceneId = agentIsIsolated
    ? (agentWorkspaceForActiveSession?.selectedSceneId ?? null)
    : null;

  const displayedWorkbenchScenes = useMemo(() => {
    if (
      activeResourceId === "science.nisar.s.ssar.rslc.v1" &&
      (orbitDirection === "ascending" || orbitDirection === "descending")
    ) {
      const prefix = orbitDirection === "ascending" ? "ASC" : "DESC";
      return scenes.filter((sc) => (sc.orbit_direction || "").trim().toUpperCase().startsWith(prefix));
    }
    return scenes;
  }, [scenes, activeResourceId, orbitDirection]);
  const displayedWorkbenchTotalCount =
    activeResourceId === "science.nisar.s.ssar.rslc.v1" &&
    (orbitDirection === "ascending" || orbitDirection === "descending")
      ? displayedWorkbenchScenes.length
      : effectiveBatchTotalCount;

  const currentTitle = useMemo(() => {
    return routeMeta(route).label;
  }, [route, locale]);

  const activeWorkbenchSourceLabel = useMemo(() => {
    if (scientificMode === "gee") {
      return "Google Earth Engine (GEE)";
    }
    if (scientificMode === "dem") {
      const demResId = DEM_CODE_TO_RESOURCE_ID[demSource] || activeResourceId;
      return localizedSourceDisplayName(demResId, locale) || agentSourceNames[demResId] || canonicalSourceDisplayName(demResId);
    }
    if (scientificMode === "orbit") {
      return translate("mapWorkbench.conditions.preciseOrbit");
    }
    if (scientificMode === "convert") {
      return translate("mapWorkbench.conditions.elevationConversion");
    }
    if (scientificMode === "burst_safe") {
      return WORKBENCH_LOCALE_TEXT[locale].modes.burstSafe;
    }
    if (isNisarLogicalResourceId(activeResourceId)) {
      return localizedSourceDisplayName(activeResourceId, locale) || CATALOG_METADATA_REGISTRY[activeResourceId]?.name || canonicalSourceDisplayName(activeResourceId);
    }
    return localizedSourceDisplayName(activeResourceId, locale) || agentSourceNames[activeResourceId] || canonicalSourceDisplayName(activeResourceId);
  }, [scientificMode, demSource, activeResourceId, agentSourceNames, locale]);

  const agentProjectedBatchCollection = useMemo(() => {
    if (!agentIsIsolated) return null;
    const projected = projectAgentSessionBatchCollection(
      agentWorkspaceForActiveSession?.batches ?? [],
      agentWorkspaceForActiveSession?.activeBatchFilter ?? "all"
    );
    return filterBatchCollectionByAoi(projected, agentEffectiveAoi);
  }, [
    agentIsIsolated,
    agentWorkspaceForActiveSession?.batches,
    agentWorkspaceForActiveSession?.activeBatchFilter,
    agentEffectiveAoi,
  ]);

  const agentTitlebarSceneCount = useMemo(
    () =>
      resolveAgentTitlebarSceneCount({
        isIsolated: agentIsIsolated,
        activeSessionId: activeAgentSessionId,
        sessionWorkspace: agentSessionWorkspace,
        draftWorkspace: agentDraftWorkspace,
      }),
    [
      agentIsIsolated,
      activeAgentSessionId,
      agentSessionWorkspace,
      agentDraftWorkspace,
    ]
  );

  const activeRailSourceLabel = useMemo(() => {
    if (effectivePageRoute !== "agent") {
      return activeWorkbenchSourceLabel;
    }
    const projected = agentProjectedBatchCollection ?? {
      batches: [],
      activeFilter: "all" as const,
    };
    return resolveAgentSessionSourceLabel({
      batches: projected.batches,
      activeFilter: projected.activeFilter,
      scenes: agentEffectiveScenes,
      effectiveResourceId: agentEffectiveSourceId ?? "",
      fallbackSourceId: agentEffectiveSourceId ?? "",
      sourceNames: agentSourceNames,
      fallbackLabel: "",
    });
  }, [
    effectivePageRoute,
    activeWorkbenchSourceLabel,
    agentProjectedBatchCollection,
    agentEffectiveScenes,
    agentEffectiveSourceId,
    agentSourceNames,
  ]);

  const contextSubtitle = useMemo(() => {
    if (route === "agent") {
      return activeSessionTitle || (hasActiveAgentSession ? translate("shell.titlebar.activeSession") : translate("shell.titlebar.newSession"));
    }
    if (route === "workbench") {
      return activeWorkbenchSourceLabel;
    }
    if (route === "insar") {
      return translate("shell.titlebar.routes.insar");
    }
    if (route === "downloads") {
      return groupedC1Tasks.length > 0
        ? translate("shell.titlebar.taskCount", { count: groupedC1Tasks.length })
        : translate("shell.titlebar.noTasks");
    }
    if (route === "settings") {
      const labels: Record<string, string> = {
        appearance: translate("settings.categories.appearance"),
        models: translate("settings.categories.models"),
        auth: translate("settings.categories.auth"),
        network_proxy: translate("settings.categories.networkProxy"),
        plugins_skills: translate("settings.categories.pluginsSkills"),
        runtime_tools: translate("settings.categories.runtimeTools"),
        remote_compute: translate("settings.categories.remoteCompute"),
        web_search: translate("settings.categories.webSearch"),
        network: translate("settings.categories.network"),
        usage_stats: translate("settings.categories.usageStats"),
        storage: translate("settings.categories.storage"),
      };
      return (settingsCategory ? labels[settingsCategory] : undefined) || translate("settings.dialog.label");
    }
    return null;
  }, [
    route,
    activeSessionTitle,
    hasActiveAgentSession,
    activeWorkbenchSourceLabel,
    c1Tasks.length,
    groupedC1Tasks.length,
    settingsCategory,
    translate,
    locale,
  ]);

  const handleToggleSyncedAgentLayer = useCallback((layerId: string) => {
    setSyncedAgentLayers((prev) =>
      prev.map((layer) => (layer.id === layerId ? { ...layer, visible: !layer.visible } : layer))
    );
  }, []);

  const handleRemoveSyncedAgentLayer = useCallback((layerId: string) => {
    setSyncedAgentLayers((prev) => prev.filter((layer) => layer.id !== layerId));
  }, []);

  const handoffSelectedSceneIds = useMemo(
    () =>
      resolveManualWorkbenchHandoffSelectedSceneIds({
        scenes: displayedWorkbenchScenes,
        checkedSceneIds,
        allMatchingSelected,
        excludedSceneIds,
      }),
    [displayedWorkbenchScenes, checkedSceneIds, allMatchingSelected, excludedSceneIds]
  );

  const manualWorkbenchHandoffAvailability = useMemo(() => {
    const isMulti = workbenchMultiBatches.length >= 2;
    if (isMulti) {
      const activeId = activeWorkbenchMultiBatchId ?? displayedBatchRef.current;
      const loadedCount = workbenchMultiBatches.reduce((sum, b) => sum + b.scenes.length, 0);
      const totalCount = workbenchMultiBatches.reduce(
        (sum, b) => sum + Math.max(b.totalCount, b.scenes.length),
        0,
      );
      const selectedCount = workbenchMultiBatches.reduce((sum, b) => {
        const ids =
          b.batchId === activeId
            ? handoffSelectedSceneIds
            : (peekResultBatchViewState(workbenchBatchViewKey(b.batchId))?.checkedSceneIds ?? []);
        return sum + ids.length;
      }, 0);
      const multiLabel = `${workbenchMultiBatches.length} 类数据源`;
      return computeManualWorkbenchHandoffAvailability({
        sourceId: activeResourceId,
        sourceLabel: multiLabel,
        loadedCount,
        totalCount,
        selectedCount,
      });
    }
    return computeManualWorkbenchHandoffAvailability({
      sourceId: activeResourceId,
      sourceLabel: activeWorkbenchSourceLabel,
      loadedCount: displayedWorkbenchScenes.length,
      totalCount: displayedWorkbenchTotalCount,
      selectedCount: handoffSelectedSceneIds.length,
    });
  }, [
    workbenchMultiBatches,
    activeWorkbenchMultiBatchId,
    activeResourceId,
    activeWorkbenchSourceLabel,
    displayedWorkbenchScenes.length,
    displayedWorkbenchTotalCount,
    handoffSelectedSceneIds,
    smartRefEpoch,
  ]);

  const effectivePendingWorkbenchHandoff = useMemo(
    () => resolvePendingWorkbenchHandoffForSession(
      scopedPendingHandoff,
      hasActiveAgentSession ? activeAgentSessionId : null
    ),
    [scopedPendingHandoff, activeAgentSessionId, hasActiveAgentSession]
  );

  const smartWorkbenchReferenceState = useMemo(() => {
    const scopeKey = hasActiveAgentSession && activeAgentSessionId ? activeAgentSessionId : "draft";
    const knownBatches = new Set<string>();
    for (const b of agentWorkspaceForActiveSession?.batches ?? []) {
      if (b.batchId) knownBatches.add(b.batchId);
    }
    if (agentWorkspaceForActiveSession?.batchId) {
      knownBatches.add(agentWorkspaceForActiveSession.batchId);
    }
    const syncedSet = syncedBatchIdsBySessionRef.current.get(scopeKey);
    if (syncedSet) {
      for (const id of syncedSet) knownBatches.add(id);
    }
    if (effectivePendingWorkbenchHandoff?.sourceBatchId) {
      knownBatches.add(effectivePendingWorkbenchHandoff.sourceBatchId);
    }
    const knownRefKeys = new Set<string>(knownReferenceKeysBySessionRef.current.get(scopeKey) ?? []);
    const isMulti = workbenchMultiBatches.length >= 2;
    const wbBatchIds = isMulti
      ? workbenchMultiBatches.map((b) => b.batchId)
      : displayedBatchRef.current
        ? [displayedBatchRef.current]
        : activeSourceView?.batch_id
          ? [activeSourceView.batch_id]
          : [];
    // Aggregate checked scene IDs across ALL multi-source batches so checking scenes on an inactive
    // batch still surfaces `引用工作台已选 N 景`.
    const aggregatedSelectedIds = isMulti
      ? workbenchMultiBatches.flatMap((b) =>
          b.batchId === (activeWorkbenchMultiBatchId ?? displayedBatchRef.current)
            ? handoffSelectedSceneIds
            : (peekResultBatchViewState(workbenchBatchViewKey(b.batchId))?.checkedSceneIds ?? [])
        )
      : handoffSelectedSceneIds;
    const selectionSig = buildWorkbenchSelectionSignature(aggregatedSelectedIds);
    const allWbScenes = isMulti
      ? workbenchMultiBatches.flatMap((b) => b.scenes)
      : displayedWorkbenchScenes;
    const effectiveWbAoi = workingAoi ?? computeBboxUnionForSync(null, allWbScenes);
    const hasImportableBatch = Boolean(
      displayedBatchRef.current ||
      activeSourceView?.batch_id ||
      workbenchMultiBatches.some((b) => Boolean(b.batchId))
    );
    const isNewEmptyConversation =
      !hasActiveAgentSession &&
      !agentDraftWorkspace.workingAoi &&
      (agentDraftWorkspace.scenes?.length ?? 0) === 0;
    return computeSmartWorkbenchReferenceState({
      availability: manualWorkbenchHandoffAvailability,
      workbenchBatchIds: wbBatchIds,
      workbenchSelectionSignature: selectionSig,
      workbenchAoi: effectiveWbAoi,
      workbenchGeometry: workingAoi ? workingGeometry : null,
      isNewEmptyConversation,
      conversationAoi: agentEffectiveAoi,
      conversationGeometry: agentEffectiveGeometry,
      hasImportableBatch,
      conversationKnownBatchIds: knownBatches,
      conversationKnownReferenceKeys: knownRefKeys,
      hasActiveHandoffChip: Boolean(effectivePendingWorkbenchHandoff),
    });
  }, [
    hasActiveAgentSession,
    activeAgentSessionId,
    agentWorkspaceForActiveSession?.batches,
    agentWorkspaceForActiveSession?.batchId,
    agentDraftWorkspace.workingAoi,
    agentDraftWorkspace.scenes,
    agentEffectiveAoi,
    agentEffectiveGeometry,
    effectivePendingWorkbenchHandoff,
    workbenchMultiBatches,
    activeWorkbenchMultiBatchId,
    activeSourceView?.batch_id,
    displayedWorkbenchScenes,
    handoffSelectedSceneIds,
    workingAoi,
    workingGeometry,
    manualWorkbenchHandoffAvailability,
    smartRefEpoch,
  ]);

  const smartManualWorkbenchHandoffAvailability = useMemo(
    () =>
      smartWorkbenchReferenceState.visible
        ? {
            ...manualWorkbenchHandoffAvailability,
            referenceMode: smartWorkbenchReferenceState.mode,
          }
        : null,
    [smartWorkbenchReferenceState, manualWorkbenchHandoffAvailability]
  );

  const applyManualWorkbenchHandoff = useCallback(
    async (options?: { switchToAgent?: boolean }) => {
      const sourceBatchId = displayedBatchRef.current;
      if (!sourceBatchId) return;
      const scopeKey = activeAgentSessionIdRef.current || "draft";
      const multiList = workbenchMultiBatchesRef.current;
      const isMulti = multiList.length >= 2;
      const activeMultiId = activeWorkbenchMultiBatchIdRef.current ?? sourceBatchId;
      const aggregatedSelectedIds = isMulti
        ? multiList.flatMap((b) =>
            b.batchId === activeMultiId
              ? handoffSelectedSceneIds
              : (peekResultBatchViewState(workbenchBatchViewKey(b.batchId))?.checkedSceneIds ?? [])
          )
        : handoffSelectedSceneIds;
      const currentSelectionSig = buildWorkbenchSelectionSignature(aggregatedSelectedIds);
      const wbBatchIds = isMulti
        ? multiList.map((b) => b.batchId).sort()
        : [sourceBatchId];
      const refKey = `${wbBatchIds.join(",")}::${currentSelectionSig}`;
      const recordReference = (snapshotId: string, extraBatchIds: readonly string[] = []) => {
        let refSet = knownReferenceKeysBySessionRef.current.get(scopeKey);
        if (!refSet) {
          refSet = new Set<string>();
          knownReferenceKeysBySessionRef.current.set(scopeKey, refSet);
        }
        const addedRefKey = refSet.has(refKey) ? null : refKey;
        refSet.add(refKey);
        let batchSet = syncedBatchIdsBySessionRef.current.get(scopeKey);
        if (!batchSet) {
          batchSet = new Set<string>();
          syncedBatchIdsBySessionRef.current.set(scopeKey, batchSet);
        }
        const addedBatchIds: string[] = [];
        for (const id of [...wbBatchIds, ...extraBatchIds]) {
          if (id && !batchSet.has(id)) {
            batchSet.add(id);
            addedBatchIds.push(id);
          }
        }
        pendingHandoffRefRollbackRef.current.set(snapshotId, {
          scopeKey,
          addedRefKey,
          addedBatchIds,
        });
        setSmartRefEpoch((v) => v + 1);
      };
      const snapshot = createWorkbenchHandoffSnapshot({
        sourceBatchId,
        sourceId: activeResourceId,
        sourceLabel: isMulti
          ? `${multiList.length} 类数据源`
          : activeWorkbenchSourceLabel,
        scenes: isMulti
          ? multiList.flatMap((b) => b.scenes)
          : displayedWorkbenchScenes,
        totalCount: isMulti
          ? multiList.reduce((sum, b) => sum + Math.max(b.totalCount, b.scenes.length), 0)
          : displayedWorkbenchTotalCount,
        checkedSceneIds: aggregatedSelectedIds,
        workingAoi,
        workingGeometry,
        aoiLabel,
      });
      if (!snapshot) return;

      const sid = activeAgentSessionIdRef.current;
      if (sid) {
        const preWs = peekAgentSessionWorkspaceState(sid);
        const preState: HandoffPreStateSnapshot = {
          workingAoi: preWs?.workingAoi ?? null,
          workingGeometry: preWs?.workingGeometry ?? null,
          aoiLabel: preWs?.aoiLabel ?? "",
          activeBatchFilter: preWs?.activeBatchFilter ?? "all",
        };
        const batchesToImport = isMulti
          ? multiList.map((b) => ({
              sourceBatchId: b.batchId,
              sourceResourceId: b.resourceId || null,
              scenes: b.scenes,
              totalCount: b.totalCount,
              selectedSceneIds:
                b.batchId === activeMultiId
                  ? handoffSelectedSceneIds
                  : (peekResultBatchViewState(workbenchBatchViewKey(b.batchId))?.checkedSceneIds ?? []),
            }))
          : [
              {
                sourceBatchId,
                sourceResourceId: snapshot.sourceId || null,
                scenes: snapshot.scenes,
                totalCount: snapshot.totalCount,
                selectedSceneIds: snapshot.selectedSceneIds,
              },
            ];
        let lastResult: { imported: { batchId: string; totalCount: number; state: AgentSessionWorkspaceState }; state: AgentSessionWorkspaceState } | undefined;
        const importedIds: string[] = [];
        const restoredAgentChecked = new Set<string>();
        try {
          for (const item of batchesToImport) {
            const res = await handoffOrchestrator.importBatch(
              () =>
                importAgentWorkbenchBatch({
                  sessionId: sid,
                  sourceBatchId: item.sourceBatchId,
                  sourceResourceId: item.sourceResourceId,
                  selectedSceneIds: item.selectedSceneIds,
                  workingAoi: snapshot.workingAoi,
                  workingGeometry: snapshot.workingGeometry,
                  aoiLabel: snapshot.aoiLabel,
                }),
              (imported) => ({
                imported,
                state: cacheImportedAgentWorkbenchBatch(imported, {
                  scenes: item.scenes,
                  rowStates: new Map<string, RowTaskState>(),
                  selectedSceneId: null,
                  activeBatchFilter: "all",
                }),
              })
            );
            if (res === undefined || activeAgentSessionIdRef.current !== sid) return;
            lastResult = res;
            importedIds.push(res.imported.batchId);
            copyResultBatchViewState(
              workbenchBatchViewKey(item.sourceBatchId),
              agentBatchViewKey(sid, res.imported.batchId),
            );
            if (item.selectedSceneIds.length > 0) {
              setResultBatchCheckedIds(
                agentBatchViewKey(sid, res.imported.batchId),
                item.selectedSceneIds,
              );
              for (const id of item.selectedSceneIds) {
                restoredAgentChecked.add(id);
                const matched = item.scenes.find((s) => s.scene_id === id);
                if (matched) agentCheckedScenesRef.current.set(id, matched);
              }
            }
          }
        } catch (error) {
          // Atomically roll back any earlier batches imported during a failed multi-batch loop.
          if (importedIds.length > 0) {
            const currentWs = peekAgentSessionWorkspaceState(sid);
            const rollbackPatch = buildDetachedWorkbenchHandoffPatch(currentWs, importedIds, preState);
            const rolledBack = setAgentSessionWorkspaceCacheState(sid, rollbackPatch);
            if (activeAgentSessionIdRef.current === sid) {
              setAgentSessionWorkspace(rolledBack);
            }
            void handoffOrchestrator.clear(() => setAgentSessionWorkspaceState(sid, rollbackPatch)).catch(() => {});
          }
          console.warn("Import manual workbench batch into Agent failed:", error);
          return;
        }
        if (!lastResult || activeAgentSessionIdRef.current !== sid) return;
        const { imported, state: saved } = lastResult;
        const effectiveSnapshot = {
          ...snapshot,
          totalCount: isMulti ? snapshot.totalCount : Math.max(imported.totalCount, snapshot.totalCount),
          importedBatchId: imported.batchId,
          importedBatchIds: importedIds,
        };
        setScopedPendingHandoff({ scopeSessionId: sid, snapshot: effectiveSnapshot, preState });
        recordReference(effectiveSnapshot.id, importedIds);
        if (restoredAgentChecked.size > 0) {
          setAgentCheckedSceneIds((prev) => {
            const next = new Set(prev);
            for (const id of restoredAgentChecked) next.add(id);
            return next;
          });
        }
        if (activeAgentSessionIdRef.current === sid) {
          setAgentSessionWorkspace(saved);
        }
      } else {
        const preDraft = agentDraftWorkspaceRef.current;
        const preState: HandoffPreStateSnapshot = {
          workingAoi: preDraft.workingAoi,
          workingGeometry: preDraft.workingGeometry,
          aoiLabel: preDraft.aoiLabel,
        };
        setScopedPendingHandoff({ scopeSessionId: null, snapshot, preState });
        recordReference(snapshot.id);
        setAgentDraftWorkspace((prev) => ({
          workingAoi: snapshot.workingAoi ?? prev.workingAoi,
          workingGeometry: snapshot.workingGeometry ?? prev.workingGeometry,
          aoiLabel: snapshot.aoiLabel || prev.aoiLabel,
          scenes: snapshot.scenes,
          batchTotalCount: snapshot.totalCount,
          resourceId: snapshot.sourceId || null,
          sourceBatchId,
          selectedSceneIds: snapshot.selectedSceneIds,
          multiBatches: isMulti
            ? multiList.map((b) => ({
                sourceBatchId: b.batchId,
                resourceId: b.resourceId || null,
                scenes: [...b.scenes],
                totalCount: Math.max(b.totalCount, b.scenes.length),
                selectedSceneIds:
                  b.batchId === activeMultiId
                    ? handoffSelectedSceneIds
                    : (peekResultBatchViewState(workbenchBatchViewKey(b.batchId))?.checkedSceneIds ?? []),
              }))
            : undefined,
        }));
      }

      setAgentPanelOpen(true);
      const focusBox =
        snapshot.workingAoi ??
        snapshot.scenes.find((s) => s.footprint_bbox)?.footprint_bbox ??
        null;
      if (focusBox) {
        agentFocusNonceRef.current += 1;
        setAgentFocusBoundsRequest({
          bbox: focusBox,
          nonce: agentFocusNonceRef.current,
        });
      }

      if (options?.switchToAgent) {
        navigate("agent");
      }
    },
    [
      activeResourceId,
      activeWorkbenchSourceLabel,
      displayedWorkbenchScenes,
      displayedWorkbenchTotalCount,
      handoffSelectedSceneIds,
      workingAoi,
      workingGeometry,
      aoiLabel,
      handoffOrchestrator,
      navigate,
    ]
  );

  const cancelManualWorkbenchHandoff = useCallback(
    async (activeHandoff: WorkbenchHandoffSnapshot, preState?: HandoffPreStateSnapshot) => {
      setScopedPendingHandoff((prev) => dismissScopedWorkbenchHandoff(prev, activeHandoff.id));
      // Roll back uncommitted reference tracking so dismissing the chip before sending lets the user re-attach cleanly.
      const rollback = pendingHandoffRefRollbackRef.current.get(activeHandoff.id);
      if (rollback) {
        pendingHandoffRefRollbackRef.current.delete(activeHandoff.id);
        if (rollback.addedRefKey) {
          knownReferenceKeysBySessionRef.current.get(rollback.scopeKey)?.delete(rollback.addedRefKey);
        }
        const batchSet = syncedBatchIdsBySessionRef.current.get(rollback.scopeKey);
        if (batchSet) {
          for (const id of rollback.addedBatchIds) batchSet.delete(id);
        }
        setSmartRefEpoch((v) => v + 1);
      }
      const sid = activeAgentSessionIdRef.current;
      if (!sid) {
        void handoffOrchestrator.clear(async () => {});
        setAgentDraftWorkspace({
          workingAoi: preState?.workingAoi ?? null,
          workingGeometry: preState?.workingGeometry ?? null,
          aoiLabel: preState?.aoiLabel ?? "",
        });
        return;
      }
      agentSessionClearGenerationsRef.current.bump(sid);
      const currentWs = peekAgentSessionWorkspaceState(sid);
      const detachIds =
        activeHandoff.importedBatchIds && activeHandoff.importedBatchIds.length > 0
          ? activeHandoff.importedBatchIds
          : (activeHandoff.importedBatchId ?? null);
      const detachPatch = buildDetachedWorkbenchHandoffPatch(
        currentWs,
        detachIds,
        preState
      );
      const updatedCache = setAgentSessionWorkspaceCacheState(sid, detachPatch);
      if (activeAgentSessionIdRef.current === sid) {
        setAgentSessionWorkspace(updatedCache);
      }
      try {
        const saved = await handoffOrchestrator.clear(() =>
          setAgentSessionWorkspaceState(sid, detachPatch)
        );
        if (saved !== undefined && activeAgentSessionIdRef.current === sid) {
          setAgentSessionWorkspace(saved);
        }
      } catch (error) {
        console.warn("Cancel Agent workbench handoff failed:", error);
      }
    },
    [handoffOrchestrator]
  );

  const handleSendManualWorkbenchToAgent = useCallback(() => {
    void applyManualWorkbenchHandoff({ switchToAgent: true });
  }, [applyManualWorkbenchHandoff]);

  const handlePullManualWorkbenchIntoAgent = useCallback(() => {
    if (effectivePendingWorkbenchHandoff) {
      const preState =
        scopedPendingHandoff?.snapshot.id === effectivePendingWorkbenchHandoff.id
          ? scopedPendingHandoff.preState
          : undefined;
      void cancelManualWorkbenchHandoff(effectivePendingWorkbenchHandoff, preState);
      return;
    }
    void applyManualWorkbenchHandoff({ switchToAgent: false });
  }, [
    effectivePendingWorkbenchHandoff,
    scopedPendingHandoff,
    cancelManualWorkbenchHandoff,
    applyManualWorkbenchHandoff,
  ]);

  const handleCancelWorkbenchHandoff = useCallback(
    (expectedSnapshotId?: string) => {
      if (!effectivePendingWorkbenchHandoff) return;
      if (expectedSnapshotId && effectivePendingWorkbenchHandoff.id !== expectedSnapshotId) {
        return;
      }
      const preState =
        scopedPendingHandoff?.snapshot.id === effectivePendingWorkbenchHandoff.id
          ? scopedPendingHandoff.preState
          : undefined;
      void cancelManualWorkbenchHandoff(effectivePendingWorkbenchHandoff, preState);
    },
    [effectivePendingWorkbenchHandoff, scopedPendingHandoff, cancelManualWorkbenchHandoff]
  );

  const handleDismissWorkbenchHandoff = useCallback((expectedSnapshotId?: string) => {
    setScopedPendingHandoff((prev) => dismissScopedWorkbenchHandoff(prev, expectedSnapshotId));
  }, []);

  const handleRestoreWorkbenchHandoff = useCallback((snapshot: WorkbenchHandoffSnapshot) => {
    const sid = activeAgentSessionIdRef.current;
    setScopedPendingHandoff((prev) =>
      restoreScopedWorkbenchHandoffIfEmpty(prev, snapshot, sid)
    );
  }, []);

  const handleActivateAgentHandoff = useCallback(
    async (snapshot: WorkbenchHandoffSnapshot) => {
      const sid = activeAgentSessionIdRef.current;
      if (!sid || !snapshot.importedBatchId) {
        throw new Error("AGENT_HANDOFF_BATCH_UNAVAILABLE");
      }
      const workspace = peekAgentSessionWorkspaceState(sid);
      const capturedBatch: AgentSessionBatchEntry = workspace?.batches?.find(
        (batch) => batch.batchId === snapshot.importedBatchId
      ) ?? {
        batchId: snapshot.importedBatchId,
        resourceId: snapshot.sourceId || null,
        revision: 0,
        scenes: snapshot.scenes,
        rowStates: new Map<string, RowTaskState>(),
        totalCount: snapshot.totalCount,
        updatedAtMs: snapshot.capturedAtMs,
      };
      const saved = await handoffOrchestrator.activateBatch(() =>
        setAgentSessionWorkspaceState(sid, {
          workingAoi: snapshot.workingAoi,
          workingGeometry: snapshot.workingGeometry,
          aoiLabel: snapshot.aoiLabel,
          batchId: capturedBatch.batchId,
          resourceId: capturedBatch.resourceId,
          scenes: capturedBatch.scenes,
          rowStates: capturedBatch.rowStates,
          batchTotalCount: capturedBatch.totalCount,
          selectedSceneId: null,
          batches: workspace?.batches?.length ? workspace.batches : [capturedBatch],
          activeBatchFilter: "all",
        })
      );
      if (saved === undefined || activeAgentSessionIdRef.current !== sid) {
        throw new Error("AGENT_HANDOFF_ACTIVATION_STALE");
      }
      setAgentSessionWorkspace(saved);
    },
    [handoffOrchestrator]
  );

  // effectivePendingWorkbenchHandoff moved above handlePullManualWorkbenchIntoAgent

  const captureCurrentWorkbenchFilterSnapshot = useCallback((): WorkbenchBatchFilterSnapshot => {
    const resId = activeResourceIdRef.current;
    const toolOpts = getWorkbenchToolOptions();
    return {
      platforms: [...platforms],
      productType,
      nisarProductLevel: isNisarLogicalResourceId(resId) ? (toolOpts.nisarProductLevel ?? null) : null,
      polarizations: [...polarizations],
      beamModes: [...beamModes],
      lookDirection,
      orbitDirection,
      relativeOrbit,
      path,
      frame,
      startDate: startDateRef.current ?? startDate,
      endDate: endDateRef.current ?? endDate,
      opticalDraft: opticalDrafts[resId] ? { ...(opticalDrafts[resId] as Record<string, unknown>) } : null,
    };
  }, [
    platforms,
    productType,
    polarizations,
    beamModes,
    lookDirection,
    orbitDirection,
    relativeOrbit,
    path,
    frame,
    startDate,
    endDate,
    opticalDrafts,
  ]);

  const applyWorkbenchSourceFormForBatch = useCallback(
    (
      nextResourceId: string,
      batchScenes: readonly SceneRow[],
      options?: {
        useGeeWhenEmpty?: boolean;
        resetOpticalDraft?: boolean;
        filterSnapshot?: WorkbenchBatchFilterSnapshot;
      }
    ) => {
      const prevResourceId = activeResourceIdRef.current;
      const snap = options?.filterSnapshot;
      if (DEM_RESOURCE_ID_TO_CODE[nextResourceId]) {
        const mappedDem = DEM_RESOURCE_ID_TO_CODE[nextResourceId];
        if (!prevResourceId.startsWith("dem.")) {
          lastImageResourceIdRef.current = prevResourceId;
        }
        setScientificMode("dem");
        setDemSource(mappedDem);
        setAutoConvertEllipsoid(
          !nextResourceId.includes("ellipsoidal") && nextResourceId !== "dem.nisar-dem.v1",
        );
        activeResourceIdRef.current = nextResourceId;
        setActiveResourceId(nextResourceId);
        setSensor(nextResourceId);
      } else {
        const useGeeMode =
          Boolean(options?.useGeeWhenEmpty) &&
          nextResourceId.startsWith("science.gee.") &&
          batchScenes.length === 0;
        if (nextResourceId !== prevResourceId) {
          applyResourceSwitchFilters(prevResourceId, nextResourceId);
        }
        setScientificMode(useGeeMode ? "gee" : "sar");
        activeResourceIdRef.current = nextResourceId;
        setActiveResourceId(nextResourceId);
        setSensor(nextResourceId);
        if (snap) {
          setPlatforms([...snap.platforms]);
          setPolarizations([...snap.polarizations]);
          setBeamModes([...snap.beamModes]);
          setLookDirection(snap.lookDirection);
          setOrbitDirection(snap.orbitDirection as typeof orbitDirection);
          setRelativeOrbit(snap.relativeOrbit);
          setPath(snap.path);
          setFrame(snap.frame);
          setProductType(snap.productType);
          if (snap.nisarProductLevel) {
            updateWorkbenchToolOptions({ nisarProductLevel: snap.nisarProductLevel as "RSLC" });
          }
          if (snap.startDate) {
            startDateRef.current = snap.startDate;
            setStartDate(snap.startDate);
          }
          if (snap.endDate) {
            endDateRef.current = snap.endDate;
            setEndDate(snap.endDate);
          }
          if (snap.opticalDraft) {
            setOpticalDrafts((prev) => ({
              ...prev,
              [nextResourceId]: snap.opticalDraft as unknown as typeof prev[string],
            }));
          }
          return inferSearchParamsFromSyncedScenes(nextResourceId, batchScenes);
        }
        setPlatforms([]);
        setPolarizations([]);
        setBeamModes([]);
        setLookDirection(null);
        setOrbitDirection("all");
        setRelativeOrbit("");
        setPath("");
        setFrame("");
        setProductType(nextResourceId === "science.sentinel-1.standard.v1" ? "SLC" : "");
        if (options?.resetOpticalDraft) {
          const optSchema = SEARCH_FILTER_SCHEMA_CATALOG.schemas.find(
            (s) => s.resource_id === nextResourceId
          );
          if (optSchema) {
            setOpticalDrafts((prev) => ({
              ...prev,
              [nextResourceId]: initialSearchFilterDraft(optSchema),
            }));
          }
        }
      }

      const inferred = inferSearchParamsFromSyncedScenes(nextResourceId, batchScenes);
      if (inferred.nisarProductLevel) {
        updateWorkbenchToolOptions({ nisarProductLevel: inferred.nisarProductLevel as "RSLC" });
        setProductType(inferred.nisarProductLevel);
      } else if (inferred.productType && !DEM_RESOURCE_ID_TO_CODE[nextResourceId]) {
        setProductType(inferred.productType);
      }
      if (inferred.startDate) {
        startDateRef.current = inferred.startDate;
        setStartDate(inferred.startDate);
      }
      if (inferred.endDate) {
        endDateRef.current = inferred.endDate;
        setEndDate(inferred.endDate);
      }
      return inferred;
    },
    [applyResourceSwitchFilters]
  );

  const activateMultiSourceBatchEntry = useCallback(
    (entry: WorkbenchMultiSourceBatch) => {
      switchingMultiSourceBatchRef.current = true;
      try {
        applyWorkbenchSourceFormForBatch(entry.resourceId, entry.scenes, {
          useGeeWhenEmpty: false,
          resetOpticalDraft: false,
          filterSnapshot: entry.filterSnapshot,
        });
        const page: BatchPageResult = {
          batch_id: entry.batchId,
          revision: entry.revision,
          page: 0,
          page_size: Math.max(RESULT_PAGE_SIZE, entry.scenes.length),
          total_count: Math.max(entry.totalCount, entry.scenes.length),
          scenes: entry.scenes,
          rows: Array.from(entry.rowStates.values()),
          state: "complete",
          loaded_count: entry.scenes.length,
        };
        // Keep sourceViewsRef aligned to the activated capsule's batchId.
        const activeView: SourceView = {
          resource_id: entry.resourceId,
          batch_id: entry.batchId,
          revision: entry.revision,
          item_count: page.total_count,
          searched_at: new Date(entry.updatedAtMs || Date.now()).toISOString(),
          pending_request_id: null,
          last_error: null,
        };
        const updatedViews = [
          ...sourceViewsRef.current.filter((v) => v.resource_id !== entry.resourceId),
          activeView,
        ];
        sourceViewsRef.current = updatedViews;
        setSourceViews(updatedViews);
        applyFirstBatchPage(page);
        activeWorkbenchMultiBatchIdRef.current = entry.batchId;
        setActiveWorkbenchMultiBatchId(entry.batchId);
        // Restore per-batch checked scene IDs from the shared SSOT store.
        const saved = peekResultBatchViewState(workbenchBatchViewKey(entry.batchId));
        const validIds = new Set(entry.scenes.map((s) => s.scene_id));
        const restoredIds = (saved?.checkedSceneIds ?? []).filter((id) => validIds.has(id));
        checkedScenesRef.current.clear();
        for (const sc of entry.scenes) {
          if (restoredIds.includes(sc.scene_id)) {
            checkedScenesRef.current.set(sc.scene_id, sc);
          }
        }
        setCheckedSceneIds(new Set(restoredIds));
        setAllMatchingSelected(false);
        setExcludedSceneIds(new Set());
      } finally {
        switchingMultiSourceBatchRef.current = false;
      }
    },
    [applyFirstBatchPage, applyWorkbenchSourceFormForBatch]
  );

  const handleSelectWorkbenchMultiBatch = useCallback(
    (batchId: string) => {
      const prevBatchId = activeWorkbenchMultiBatchIdRef.current ?? displayedBatchRef.current;
      if (prevBatchId && prevBatchId !== batchId) {
        // Persist live checkedSceneIdsRef (NOT checkedScenesRef which historically held unchecked rows).
        setResultBatchCheckedIds(
          workbenchBatchViewKey(prevBatchId),
          Array.from(checkedSceneIdsRef.current),
        );
        const prevFilterSnap = captureCurrentWorkbenchFilterSnapshot();
        const updatedList = workbenchMultiBatchesRef.current.map((b) =>
          b.batchId === prevBatchId ? { ...b, filterSnapshot: prevFilterSnap } : b
        );
        workbenchMultiBatchesRef.current = updatedList;
        setWorkbenchMultiBatches(updatedList);
      }
      const target = workbenchMultiBatchesRef.current.find((b) => b.batchId === batchId);
      if (!target) return;
      activateMultiSourceBatchEntry(target);
    },
    [activateMultiSourceBatchEntry, captureCurrentWorkbenchFilterSnapshot]
  );

  const handleToggleWorkbenchMultiBatchVisibility = useCallback((batchId: string) => {
    setWorkbenchMultiBatches((prev) => {
      const next = prev.map((b) =>
        b.batchId === batchId ? { ...b, visible: !b.visible } : b
      );
      workbenchMultiBatchesRef.current = next;
      return next;
    });
  }, []);

  const handleRemoveWorkbenchMultiBatch = useCallback(
    (batchId: string) => {
      const prev = workbenchMultiBatchesRef.current;
      const remaining = prev.filter((b) => b.batchId !== batchId);
      if (remaining.length === prev.length) return;
      const wasActive = (activeWorkbenchMultiBatchIdRef.current ?? displayedBatchRef.current) === batchId;
      if (remaining.length <= 1) {
        workbenchMultiBatchesRef.current = [];
        setWorkbenchMultiBatches([]);
        activeWorkbenchMultiBatchIdRef.current = null;
        setActiveWorkbenchMultiBatchId(null);
        if (wasActive && remaining.length === 1) {
          activateMultiSourceBatchEntry(remaining[0]);
        }
        return;
      }
      workbenchMultiBatchesRef.current = remaining;
      setWorkbenchMultiBatches(remaining);
      if (wasActive) {
        activateMultiSourceBatchEntry(remaining[0]);
      }
    },
    [activateMultiSourceBatchEntry]
  );

  const handleOpenAgentInMapWorkbench = useCallback(
    async (targetResourceId?: string | null, targetBatchId?: string | null) => {
      const sid = activeAgentSessionIdRef.current;
      const ws = sid ? peekAgentSessionWorkspaceState(sid) : null;
      const draft = agentDraftWorkspaceRef.current;
      const resolved = resolveAgentReverseSyncFromWorkspace({
        sessionId: sid,
        sessionWorkspace: ws,
        draftWorkspace: draft,
        targetResourceId,
        targetBatchId,
      });
      const {
        targetAoi,
        targetGeo,
        targetLabel,
        resolvedResourceId,
        resolvedBatchId,
        resolvedBatchRevision,
        resolvedBatchTotalCount,
        resolvedRowStates,
      } = resolved;

      const syncRequestGeneration = ++sourceSwitchGenerationRef.current;
      const pendingReqId = activeSearchIdRef.current;
      if (pendingReqId) {
        activeSearchIdRef.current = null;
        void cancelCatalogSearch(pendingReqId).catch(() => {});
      }
      pollerRef.current?.stopSearch();
      searchingRef.current = false;
      setSearching(false);

      const registeredIds = new Set<string>([
        ...availableSources.map((s) => s.resource_id),
        ...Object.keys(CATALOG_METADATA_REGISTRY),
        ...Object.keys(DEM_RESOURCE_ID_TO_CODE),
      ]);

      const multiResolved = resolveAllAgentReverseSyncBatches({
        sessionId: sid,
        batches: ws?.batches ?? [],
        targetBatchId,
        activeBatchFilter: ws?.activeBatchFilter ?? "all",
        registeredIds,
        resolveShortLabel: (candidate, normalizedResourceId) =>
          canonicalAgentDatasetShortName(
            normalizedResourceId,
            candidate.scenes,
            agentSourceNames,
            candidate.sourceLabel ?? null
          ),
        fallbackResourceId: activeResourceIdRef.current,
      });

      const isMultiBatchSync = multiResolved.batches.length >= 2;
      let hydratedPage: BatchPageResult | null = null;
      let syncedScenes = resolved.syncedScenes;
      if (!isMultiBatchSync && syncedScenes.length === 0 && resolvedBatchId && !isFixtureBackend()) {
        try {
          hydratedPage = await getBatchPage(
            resolvedBatchId,
            resolvedBatchRevision,
            0,
            RESULT_PAGE_SIZE
          );
          if (sourceSwitchGenerationRef.current !== syncRequestGeneration) return;
          syncedScenes = hydratedPage.scenes ?? [];
        } catch {
          if (sourceSwitchGenerationRef.current !== syncRequestGeneration) return;
          // Fall through cleanly: AOI and source still sync without stale previous results.
        }
      }

      const hydratedMultiBatches: WorkbenchMultiSourceBatch[] = [];
      if (isMultiBatchSync) {
        for (const candidate of multiResolved.batches) {
          if (candidate.scenes.length === 0 && candidate.batchId && !isFixtureBackend()) {
            try {
              const p = await getBatchPage(
                candidate.batchId,
                candidate.revision,
                0,
                RESULT_PAGE_SIZE
              );
              if (sourceSwitchGenerationRef.current !== syncRequestGeneration) return;
              const rows = new Map<string, RowTaskState>();
              for (const r of p.rows ?? []) rows.set(r.item_id, r);
              hydratedMultiBatches.push({
                ...candidate,
                revision: p.revision,
                scenes: p.scenes ?? [],
                totalCount: Math.max(p.total_count ?? 0, p.scenes?.length ?? 0),
                rowStates: rows.size > 0 ? rows : candidate.rowStates,
              });
              continue;
            } catch {
              if (sourceSwitchGenerationRef.current !== syncRequestGeneration) return;
            }
          }
          hydratedMultiBatches.push(candidate);
        }
      }
      const nonEmptyMulti = hydratedMultiBatches.filter(
        (b) => b.scenes.length > 0 || b.totalCount > 0
      );
      const effectiveMultiBatches =
        nonEmptyMulti.length >= 2
          ? nonEmptyMulti
          : nonEmptyMulti.length === 0 && hydratedMultiBatches.length >= 2
            ? hydratedMultiBatches
            : [];
      const activeMultiEntry =
        effectiveMultiBatches.length >= 2
          ? (effectiveMultiBatches.find((b) => b.batchId === multiResolved.activeBatchId) ??
              effectiveMultiBatches[0])
          : null;

      if (activeMultiEntry) {
        syncedScenes = activeMultiEntry.scenes;
      }

      const unwrappedTargetPolygon = normalizeReverseSyncPolygonGeometry(targetGeo, null);
      const effectiveGeo =
        unwrappedTargetPolygon ?? normalizeReverseSyncPolygonGeometry(null, targetAoi);
      const effectiveAoi = targetAoi ?? computeBboxFromPolygonGeometry(effectiveGeo);
      const hasAoiOrScenes = Boolean(
        effectiveAoi || effectiveGeo || syncedScenes.length > 0 || effectiveMultiBatches.length >= 2
      );
      const geeWorkspaceKey: `agent:${string}` = sid ? `agent:${sid}` : "agent:draft";

      if (!hasAoiOrScenes) {
        unifiedMapLayerStore.copyWorkspaceTo(geeWorkspaceKey, "manual");
        navigate("workbench");
        return;
      }

      // 1 & 2. Switch dataset, scientific mode, and inferred search parameters BEFORE loading scenes.
      const prevResourceId = activeResourceIdRef.current;
      const normalizedResolvedResourceId = activeMultiEntry
        ? activeMultiEntry.resourceId
        : normalizeReverseSyncResourceId(resolvedResourceId, syncedScenes, registeredIds);
      const nextResourceId = normalizedResolvedResourceId ?? prevResourceId;
      unifiedMapLayerStore.clearUnpinnedLayers("manual");
      setGeodataRasterOverlay(null);
      lastCompletedGeodataSearchRef.current = null;
      const inferred = applyWorkbenchSourceFormForBatch(nextResourceId, syncedScenes, {
        useGeeWhenEmpty: true,
        resetOpticalDraft: true,
      });

      // 3. Sync AOI (real polygon + bbox + label + backend working_aoi persistence).
      const aoiDisplayLabel =
        (targetLabel && targetLabel.trim()) ||
        (effectiveAoi
          ? `${effectiveAoi.south.toFixed(2)}°~${effectiveAoi.north.toFixed(2)}°N, ${effectiveAoi.west.toFixed(2)}°~${effectiveAoi.east.toFixed(2)}°E`
          : translate("mapWorkbench.desktop.globalView"));
      const aoiSelectionVersion = ++aoiSelectionVersionRef.current;
      const mutationEpoch = advanceWorkingAoiMutationEpoch();
      const isAoiCurrent = () =>
        aoiSelectionVersion === aoiSelectionVersionRef.current &&
        mutationEpoch === captureWorkingAoiMutationEpoch();

      if (effectiveAoi && effectiveGeo) {
        setWorkingAoiState(effectiveAoi);
        setWorkingGeometry(effectiveGeo);
        setAoiLabel(aoiDisplayLabel);
        setSearchError(null);
        setFailoverBanner(null);
        setAoiErrorResetRevision((revision) => revision + 1);
        const persistKind = unwrappedTargetPolygon !== null ? "manual_polygon" : "manual_bbox";
        void setWorkingAoi(effectiveGeo as Json, aoiDisplayLabel, persistKind, {
          shouldCommit: isAoiCurrent,
        })
          .then((res) => {
            if (!isAoiCurrent() || isCancelledWorkingAoiResult(res)) return;
            if (!res || !res.ok) {
              emitTopToast({
                tone: "danger",
                text: formatAoiSaveError(res, translate("mapWorkbench.desktop.saveAoiBackendFailed")),
              });
              void syncWorkingAoiFromStoreRef.current().catch(() => {});
            }
          })
          .catch((err) => {
            if (!isAoiCurrent()) return;
            emitTopToast({
              tone: "danger",
              text: formatAoiSaveError(err, translate("mapWorkbench.desktop.saveAoiBackendFailed")),
            });
            void syncWorkingAoiFromStoreRef.current().catch(() => {});
          });
      } else if (syncedScenes.length > 0) {
        // Avoid leaving an unrelated stale AOI polygon from a previous region over synced scenes.
        setWorkingAoiState(null);
        setWorkingGeometry(null);
        setAoiLabel(translate("mapWorkbench.desktop.globalView"));
        setSearchError(null);
        setFailoverBanner(null);
        setAoiErrorResetRevision((revision) => revision + 1);
        void clearWorkingAoi({ shouldCommit: isAoiCurrent })
          .then((res) => {
            if (!isAoiCurrent() || isCancelledWorkingAoiResult(res)) return;
            if (!res || !res.ok) {
              emitTopToast({
                tone: "danger",
                text: formatAoiSaveError(res, translate("mapWorkbench.desktop.clearAoiFailed")),
              });
              void syncWorkingAoiFromStoreRef.current().catch(() => {});
            }
          })
          .catch((err) => {
            if (!isAoiCurrent()) return;
            emitTopToast({
              tone: "danger",
              text: formatAoiSaveError(err, translate("mapWorkbench.desktop.clearAoiFailed")),
            });
            void syncWorkingAoiFromStoreRef.current().catch(() => {});
          });
      }

      // 4. Load ALL synced batches (N >= 2) or the single synced batch into Manual Workbench.
      //    When a standard catalog source arrives with scenes but no batchId, freeze a real
      //    SourceView batch via recordSourceViewBatch so download/clip/select-all all work.
      const recordSyncedIdsForSession = (
        ids: readonly string[],
        selectionIds: readonly string[] = [],
        displayedWbIds?: readonly string[],
      ) => {
        const scopeKey = sid || "draft";
        let set = syncedBatchIdsBySessionRef.current.get(scopeKey);
        if (!set) {
          set = new Set<string>();
          syncedBatchIdsBySessionRef.current.set(scopeKey, set);
        }
        for (const id of ids) {
          if (id) set.add(id);
        }
        // Record the baseline referenceKey matching what smartWorkbenchReferenceState computes
        // so switching straight back to the originating conversation after syncing never falsely pops the pill.
        const keyIds = Array.from(new Set((displayedWbIds ?? ids).filter(Boolean))).sort();
        if (keyIds.length > 0) {
          const selSig = buildWorkbenchSelectionSignature(selectionIds);
          const baselineRefKey = `${keyIds.join(",")}::${selSig}`;
          let refSet = knownReferenceKeysBySessionRef.current.get(scopeKey);
          if (!refSet) {
            refSet = new Set<string>();
            knownReferenceKeysBySessionRef.current.set(scopeKey, refSet);
          }
          refSet.add(baselineRefKey);
        }
        setSmartRefEpoch((v) => v + 1);
      };

      if (effectiveMultiBatches.length >= 2 && activeMultiEntry) {
        const nowIso = new Date().toISOString();
        const nextViewByRes = new Map<string, SourceView>();
        for (const v of sourceViewsRef.current) {
          nextViewByRes.set(v.resource_id, v);
        }
        for (const entry of effectiveMultiBatches) {
          suppressedAoiOnlyResourcesRef.current.delete(entry.resourceId);
          clearedSourceBatchesRef.current.delete(entry.resourceId);
          nextViewByRes.set(entry.resourceId, {
            resource_id: entry.resourceId,
            batch_id: entry.batchId,
            revision: entry.revision,
            item_count: Math.max(entry.totalCount, entry.scenes.length),
            searched_at: nowIso,
            pending_request_id: null,
            last_error: null,
          });
        }
        const mergedViews = Array.from(nextViewByRes.values());
        sourceViewsRef.current = mergedViews;
        setSourceViews(mergedViews);
        const activeView = nextViewByRes.get(activeMultiEntry.resourceId) ?? null;
        syncedAgentWorkbenchBatchRef.current = activeView
          ? { resourceId: activeMultiEntry.resourceId, view: activeView }
          : null;
        for (const entry of effectiveMultiBatches) {
          copyResultBatchViewState(
            agentBatchViewKey(sid, entry.batchId),
            workbenchBatchViewKey(entry.batchId),
          );
        }
        workbenchMultiBatchesRef.current = effectiveMultiBatches;
        setWorkbenchMultiBatches(effectiveMultiBatches);
        activeWorkbenchMultiBatchIdRef.current = activeMultiEntry.batchId;
        setActiveWorkbenchMultiBatchId(activeMultiEntry.batchId);
        activateMultiSourceBatchEntry(activeMultiEntry);
        const syncedSelectionIds = effectiveMultiBatches.flatMap(
          (b) => peekResultBatchViewState(workbenchBatchViewKey(b.batchId))?.checkedSceneIds ?? []
        );
        recordSyncedIdsForSession(effectiveMultiBatches.map((b) => b.batchId), syncedSelectionIds);
      } else if (syncedScenes.length > 0) {
        workbenchMultiBatchesRef.current = [];
        setWorkbenchMultiBatches([]);
        activeWorkbenchMultiBatchIdRef.current = null;
        setActiveWorkbenchMultiBatchId(null);
        suppressedAoiOnlyResourcesRef.current.delete(nextResourceId);
        // Capture generation AFTER applyResourceSwitchFilters() completes so a cross-resource
        // sync never invalidates its own recordSourceViewBatch / getBatchPage continuation,
        // while still aborting if the user switches resources concurrently during the await.
        const freezeRequestGeneration = sourceSwitchGenerationRef.current;
        let adoptedBatchId = resolvedBatchId;
        let adoptedRevision = resolvedBatchRevision;
        let adoptedViewFromFreeze: SourceView | null = null;
        if (!adoptedBatchId && !OPEN_GEODATA_RESOURCE_TO_DATASET[nextResourceId]) {
          try {
            const freezeProvider =
              syncedScenes[0]?.provider ||
              getActiveDatasetProvider(nextResourceId) ||
              "asf";
            const outcome = await recordSourceViewBatch({
              resource_id: nextResourceId,
              aoi_name: aoiDisplayLabel || null,
              aoi_geojson: effectiveGeo,
              query: {
                ...(inferred.startDate ? { start_date: inferred.startDate } : {}),
                ...(inferred.endDate ? { end_date: inferred.endDate } : {}),
                ...(inferred.productType ? { product_type: inferred.productType } : {}),
              },
              candidates: syncedScenes
                .slice(0, 2000)
                .map((sc) => sceneRowToSnapshotItem(sc, freezeProvider)),
              remote_total: Math.max(resolvedBatchTotalCount, syncedScenes.length),
            });
            if (sourceSwitchGenerationRef.current !== freezeRequestGeneration) return;
            if (outcome?.persisted === true && outcome.view.batch_id) {
              adoptedViewFromFreeze = outcome.view;
              adoptedBatchId = outcome.view.batch_id;
              adoptedRevision = outcome.view.revision ?? 0;
              try {
                hydratedPage = await getBatchPage(
                  adoptedBatchId,
                  adoptedRevision,
                  0,
                  RESULT_PAGE_SIZE
                );
                if (sourceSwitchGenerationRef.current !== freezeRequestGeneration) return;
              } catch {
                // Fall back to synthesized page from syncedScenes + frozen batch metadata.
              }
            }
          } catch (freezeErr) {
            console.warn("[DesktopWorkbench] Failed to freeze reverse-synced scenes into SourceView batch:", {
              resourceId: nextResourceId,
              error: formatBridgeErrorValue(freezeErr) || String(freezeErr),
            });
          }
        }
        if (resolvedBatchId && adoptedBatchId) {
          copyResultBatchViewState(
            agentBatchViewKey(sid, resolvedBatchId),
            workbenchBatchViewKey(adoptedBatchId),
          );
        }
        if (adoptedBatchId) {
          const totalCount = Math.max(
            hydratedPage?.total_count ?? adoptedViewFromFreeze?.item_count ?? resolvedBatchTotalCount,
            syncedScenes.length
          );
          const mergedRows =
            hydratedPage?.rows && hydratedPage.rows.length > 0
              ? hydratedPage.rows
              : Array.from(resolvedRowStates.values());
          const page: BatchPageResult = hydratedPage ?? {
            batch_id: adoptedBatchId,
            revision: adoptedRevision,
            page: 0,
            page_size: Math.max(RESULT_PAGE_SIZE, syncedScenes.length),
            total_count: totalCount,
            scenes: syncedScenes,
            rows: mergedRows,
            state: "complete",
            loaded_count: syncedScenes.length,
          };
          clearedSourceBatchesRef.current.delete(nextResourceId);
          const nextView: SourceView = adoptedViewFromFreeze ?? {
            resource_id: nextResourceId,
            batch_id: page.batch_id,
            revision: page.revision,
            item_count: page.total_count,
            searched_at: new Date().toISOString(),
            pending_request_id: null,
            last_error: null,
          };
          const nextViews = [
            ...sourceViewsRef.current.filter((v) => v.resource_id !== nextResourceId),
            nextView,
          ];
          syncedAgentWorkbenchBatchRef.current = { resourceId: nextResourceId, view: nextView };
          sourceViewsRef.current = nextViews;
          setSourceViews(nextViews);
          applyFirstBatchPage(page);
          const saved = peekResultBatchViewState(workbenchBatchViewKey(adoptedBatchId));
          const validIds = new Set(page.scenes.map((s) => s.scene_id));
          const restoredIds = (saved?.checkedSceneIds ?? []).filter((id) => validIds.has(id));
          if (restoredIds.length > 0) {
            checkedScenesRef.current.clear();
            for (const sc of page.scenes) {
              if (restoredIds.includes(sc.scene_id)) {
                checkedScenesRef.current.set(sc.scene_id, sc);
              }
            }
            setCheckedSceneIds(new Set(restoredIds));
          }
          recordSyncedIdsForSession(
            [adoptedBatchId, ...(resolvedBatchId ? [resolvedBatchId] : [])],
            restoredIds,
            [adoptedBatchId],
          );
        } else {
          syncedAgentWorkbenchBatchRef.current = null;
          activateNonBatchSceneList(syncedScenes);
          if (resolvedRowStates.size > 0) {
            setRowStates(resolvedRowStates);
          }
        }
      } else {
        workbenchMultiBatchesRef.current = [];
        setWorkbenchMultiBatches([]);
        activeWorkbenchMultiBatchIdRef.current = null;
        setActiveWorkbenchMultiBatchId(null);
        // AOI-only sync: suppress stale SourceView auto-rehydration for nextResourceId
        // across both the source auto-load effect and route-entry source_views refreshes
        // until the user explicitly searches again or adopts a non-empty batch.
        const staleView = sourceViewsRef.current.find((v) => v.resource_id === nextResourceId);
        if (staleView?.batch_id) {
          clearedSourceBatchesRef.current.set(
            nextResourceId,
            `${staleView.batch_id}:${staleView.revision ?? 0}`,
          );
        }
        suppressedAoiOnlyResourcesRef.current.add(nextResourceId);
        const remainingViews = sourceViewsRef.current.filter(
          (v) => v.resource_id !== nextResourceId
        );
        sourceViewsRef.current = remainingViews;
        setSourceViews(remainingViews);
        if (syncedAgentWorkbenchBatchRef.current?.resourceId === nextResourceId) {
          syncedAgentWorkbenchBatchRef.current = null;
        }
        beginResultTransition();
        setSourceViewLoading(false);
      }

      // 5. Remove any redundant duplicate overlay chip/layer for this adopted session.
      const ownerSessionId = sid || "draft";
      setSyncedAgentLayers((prev) => prev.filter((l) => l.sessionId !== ownerSessionId));

      // 6. Copy GEE layers AFTER applyResourceSwitchFilters (which clears unpinned GEE layers).
      unifiedMapLayerStore.copyWorkspaceTo(geeWorkspaceKey, "manual");

      // 7. Smoothly fit the Map Workbench viewport to the synced AOI & scenes.
      const allSyncedScenesForFocus =
        effectiveMultiBatches.length >= 2
          ? effectiveMultiBatches.flatMap((b) => b.scenes)
          : syncedScenes;
      const focusBbox = computeBboxUnionForSync(effectiveAoi, allSyncedScenesForFocus);
      if (focusBbox) {
        manualFocusNonceRef.current += 1;
        setManualFocusBoundsRequest({
          bbox: focusBbox,
          nonce: manualFocusNonceRef.current,
        });
      }

      navigate("workbench");
      notifyMapResizeSettledNextFrame();
      const totalMultiCount = effectiveMultiBatches.reduce(
        (sum, b) => sum + Math.max(b.totalCount, b.scenes.length),
        0
      );
      emitTopToast({
        tone: "success",
        text:
          effectiveMultiBatches.length >= 2
            ? translate("mapWorkbench.map.multiSourceSyncedToast", {
                aoi: aoiDisplayLabel,
                sources: effectiveMultiBatches.length,
                count: totalMultiCount,
              })
            : syncedScenes.length > 0
              ? translate("mapWorkbench.map.syncedToWorkbenchToast", {
                  aoi: aoiDisplayLabel,
                  count: syncedScenes.length,
                })
              : translate("mapWorkbench.map.syncedAoiToWorkbenchToast", {
                  aoi: aoiDisplayLabel,
                }),
      });
    },
    [
      activateMultiSourceBatchEntry,
      activateNonBatchSceneList,
      agentSourceNames,
      applyFirstBatchPage,
      applyWorkbenchSourceFormForBatch,
      availableSources,
      beginResultTransition,
      navigate,
      translate,
    ]
  );

  const handleOpenTileDownloadWorkbench = useCallback(
    (suggestedTileSource: string) => {
      if (suggestedTileSource && suggestedTileSource !== "current") {
        const currentOpts = getWorkbenchToolOptions();
        const nextMax = getXyzSourceMaxZoom(suggestedTileSource);
        const clippedZooms = normalizeXyzZooms(
          currentOpts.xyzTileZooms?.length ? currentOpts.xyzTileZooms : [currentOpts.xyzTileZoom],
          Math.min(15, nextMax),
          nextMax,
        );
        updateWorkbenchToolOptions({
          xyzTileSource: suggestedTileSource as WorkbenchToolOptionsSnapshot["xyzTileSource"],
          xyzTileZooms: clippedZooms,
          xyzTileZoom: clippedZooms[clippedZooms.length - 1] ?? Math.min(15, nextMax),
          xyzWaybackProbedMaxZoom: null,
        });
        setWaybackPreviewOverlay(null);
        setOpticalDrafts((prev) => {
          const existing = prev["auxiliary.xyz-tiles.v1"];
          if (!existing || (!("xyz_zooms" in existing) && !("xyz_zoom" in existing))) {
            return prev;
          }
          const {
            xyz_zooms: _discardZooms,
            xyz_zoom: _discardZoom,
            ...rest
          } = existing as SearchFilterDraft & {
            xyz_zooms?: number[];
            xyz_zoom?: string;
          };
          return {
            ...prev,
            "auxiliary.xyz-tiles.v1": rest,
          };
        });
      }
      setScientificMode("sar");
      navigate("workbench");
      void handleSelectSource("auxiliary.xyz-tiles.v1").catch(() => {});
    },
    [navigate, handleSelectSource],
  );

  const useAgentTopbarAoi =
    effectivePageRoute === "agent" || effectivePageRoute === "history";
  const aoiSummaryText = useMemo(() => {
    const activeAoi = useAgentTopbarAoi ? agentEffectiveAoi : workingAoi;
    const activeLabel = useAgentTopbarAoi ? agentEffectiveAoiLabel : aoiLabel;
    if (!activeAoi) return null;
    if (activeLabel && activeLabel.trim()) return activeLabel.trim();
    return `${activeAoi.south.toFixed(2)}°~${activeAoi.north.toFixed(2)}°N, ${activeAoi.west.toFixed(2)}°~${activeAoi.east.toFixed(2)}°E`;
  }, [useAgentTopbarAoi, agentEffectiveAoi, agentEffectiveAoiLabel, workingAoi, aoiLabel]);

  const [dataCatalogOpen, setDataCatalogOpen] = useState(false);
  const [dataCatalogInitialCategory, setDataCatalogInitialCategory] = useState<"open-science" | undefined>(undefined);
  const [dataCatalogInitialQuery, setDataCatalogInitialQuery] = useState<string>("");
  const [dataCatalogGeeOnly, setDataCatalogGeeOnly] = useState(false);
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [guidedTourOpen, setGuidedTourOpen] = useState(false);
  const prevCatalogRouteRef = useRef<ShellRoute>(route);
  const guidedTourOpenRef = useRef(guidedTourOpen);
  guidedTourOpenRef.current = guidedTourOpen;
  useEffect(() => {
    if (prevCatalogRouteRef.current !== route) {
      prevCatalogRouteRef.current = route;
      if (!guidedTourOpenRef.current) {
        setDataCatalogOpen(false);
        setDataCatalogGeeOnly(false);
      }
    }
  }, [route]);
  const [guidedTourPromptOpen, setGuidedTourPromptOpen] = useState(false);
  const [tourExpandSearchSignal, setTourExpandSearchSignal] = useState(0);
  const [tourOpenAddProviderSignal, setTourOpenAddProviderSignal] = useState(0);
  const tourReturnRouteRef = useRef<ShellRoute>("agent");
  const guidedTourCatalogSummary = useMemo(
    () => computeGuidedTourCatalogSummary(availableSources),
    [availableSources]
  );
  const [welcomeOnboardingOpen, setWelcomeOnboardingOpen] = useState<boolean>(() => {
    if (typeof window === "undefined") return false;
    const search = window.location.search || "";
    const hash = window.location.hash || "";
    if (search.includes("onboarding=1") || hash.includes("onboarding=1")) {
      return true;
    }
    return false;
  });
  const [onboardingResolved, setOnboardingResolved] = useState<boolean>(() => {
    if (typeof window === "undefined") return true;
    const search = window.location.search || "";
    const hash = window.location.hash || "";
    if (
      search.includes("onboarding=1") ||
      hash.includes("onboarding=1") ||
      search.includes("no_onboarding=1") ||
      hash.includes("harness") ||
      window.navigator?.userAgent?.includes("jsdom")
    ) {
      return true;
    }
    return !isTauriDesktopHost();
  });
  const [workbenchMountReady, setWorkbenchMountReady] = useState<boolean>(
    () => onboardingResolved && !welcomeOnboardingOpen
  );

  const showAvailableUpdateToast = Boolean(
    availableTitlebarUpdate?.has_update &&
      availableUpdateNormVersion &&
      !updateDialogOpen &&
      !welcomeOnboardingOpen &&
      (onboardingResolved || !isTauriDesktopHost()) &&
      dismissedUpdateToastVersion !== availableUpdateNormVersion &&
      hasOpenedUpdateDialogForVersion !== availableUpdateNormVersion
  );

  useEffect(() => {
    if (onboardingResolved && !welcomeOnboardingOpen && !workbenchMountReady) {
      setWorkbenchMountReady(true);
    }
  }, [onboardingResolved, welcomeOnboardingOpen, workbenchMountReady]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const search = window.location.search || "";
    const hash = window.location.hash || "";
    if (
      search.includes("onboarding=1") ||
      hash.includes("onboarding=1") ||
      search.includes("no_onboarding=1") ||
      hash.includes("harness") ||
      window.navigator?.userAgent?.includes("jsdom")
    ) {
      setOnboardingResolved(true);
      return;
    }
    const isDesktop = isTauriDesktopHost();
    let cancelled = false;
    void getDesktopOnboardingState()
      .then((state) => {
        if (cancelled) return;
        if (state && typeof state.completed === "boolean") {
          setWelcomeOnboardingOpen(!state.completed);
          setOnboardingResolved(true);
          return;
        }
        if (isDesktop) {
          setWelcomeOnboardingOpen(true);
          setOnboardingResolved(true);
          return;
        }
        let localCompleted = false;
        try {
          localCompleted = window.localStorage.getItem(WELCOME_ONBOARDING_STORAGE_KEY) === "1";
        } catch {
          localCompleted = false;
        }
        setWelcomeOnboardingOpen(!localCompleted);
        setOnboardingResolved(true);
      })
      .catch(() => {
        if (cancelled) return;
        setWelcomeOnboardingOpen(true);
        setOnboardingResolved(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const [welcomeCacheDir, setWelcomeCacheDir] = useState<string>("");
  const [welcomeDefaultCacheDir, setWelcomeDefaultCacheDir] = useState<string>("");
  const [welcomeInstallRoot, setWelcomeInstallRoot] = useState<string>("");
  const [tiandituToken, setTiandituToken] = useState<string>("");

  useEffect(() => {
    let cancelled = false;
    let receivedLiveUpdate = false;
    void getNetworkSettings()
      .then((net) => {
        if (cancelled || receivedLiveUpdate) return;
        if (net && "ok" in net && net.ok && typeof net.tianditu_token === "string") {
          setTiandituToken(net.tianditu_token.trim());
        }
      })
      .catch(() => {});
    const handleTokenUpdated = (event: Event) => {
      receivedLiveUpdate = true;
      const detail = (event as CustomEvent<{ token?: string }>).detail;
      if (detail && typeof detail.token === "string") {
        setTiandituToken(detail.token.trim());
      }
    };
    if (typeof window !== "undefined") {
      window.addEventListener(TIANDITU_TOKEN_UPDATED_EVENT, handleTokenUpdated);
    }
    return () => {
      cancelled = true;
      if (typeof window !== "undefined") {
        window.removeEventListener(TIANDITU_TOKEN_UPDATED_EVENT, handleTokenUpdated);
      }
    };
  }, []);

  useEffect(() => {
    if (!welcomeOnboardingOpen) return;
    let cancelled = false;
    void Promise.allSettled([
      getNetworkSettings(),
      getRuntimeComponents(),
      getCacheSummary(),
    ]).then(([netRes, rtRes, cacheRes]) => {
      if (cancelled) return;
      let resolvedCustomCache = "";
      if (netRes.status === "fulfilled" && netRes.value && "ok" in netRes.value && netRes.value.ok) {
        const rawCacheDir = (netRes.value.cache_dir || "").trim();
        // Browser-preview mockNetworkSettings uses a template string containing "<user>";
        // real Tauri NetworkSettings defaults to "" (application data cache directory).
        resolvedCustomCache = rawCacheDir.includes("<user>") ? "" : rawCacheDir;
        setWelcomeCacheDir(resolvedCustomCache);
      }
      if (rtRes.status === "fulfilled" && rtRes.value?.install_root) {
        setWelcomeInstallRoot(rtRes.value.install_root.trim());
      }
      if (
        !resolvedCustomCache &&
        cacheRes.status === "fulfilled" &&
        cacheRes.value &&
        typeof cacheRes.value.cache_dir === "string"
      ) {
        setWelcomeDefaultCacheDir(cacheRes.value.cache_dir.trim());
      }
    });
    return () => {
      cancelled = true;
    };
  }, [welcomeOnboardingOpen]);

  const startGuidedTour = useCallback(() => {
    tourReturnRouteRef.current = effectivePageRouteRef.current;
    setShowAdminModal(false);
    setDataCatalogOpen(false);
    setTourOpenAddProviderSignal(0);
    setWelcomeOnboardingOpen(false);
    setGuidedTourPromptOpen(false);
    navigate("agent");
    setGuidedTourOpen(true);
  }, [navigate]);

  const handleGuidedTourStepEnter = useCallback(
    (step: GuidedTourStepConfig) => {
      setShowAdminModal(Boolean(step.openAdminModal));
      if (step.openCatalog) {
        setDataCatalogGeeOnly(false);
        setDataCatalogOpen(true);
      } else {
        setDataCatalogOpen(false);
      }
      if (step.settingsCategory) {
        setSettingsCategory(step.settingsCategory);
      }
      if (step.openAddProviderCatalog) {
        setTourOpenAddProviderSignal((n) => n + 1);
      } else {
        setTourOpenAddProviderSignal(0);
      }
      navigate(step.route);
      if (step.expandSearchPanel) {
        setTourExpandSearchSignal((n) => n + 1);
      }
    },
    [navigate, setSettingsCategory]
  );

  const finishGuidedTour = useCallback(
    (options?: { stayOnCurrent?: boolean; restoreRoute?: boolean }) => {
      setGuidedTourOpen(false);
      setGuidedTourPromptOpen(false);
      setShowAdminModal(false);
      setDataCatalogOpen(false);
      setTourOpenAddProviderSignal(0);
      try {
        if (typeof window !== "undefined") {
          window.localStorage.setItem(GUIDED_TOUR_STORAGE_KEY, "1");
        }
      } catch {
        // ignore storage errors
      }
      if (options?.stayOnCurrent) {
        return;
      }
      if (options?.restoreRoute && tourReturnRouteRef.current) {
        navigate(tourReturnRouteRef.current);
        return;
      }
      navigate("agent");
    },
    [navigate]
  );

  const handlePickWelcomeCacheDir = useCallback(async () => {
    try {
      const picked = await pickDirectory("选择缓存目录");
      if (!picked || !picked.ok || !picked.path?.trim()) return;
      const nextCacheDir = picked.path.trim();
      await enqueueNetworkSettingsMutation(async () => {
        const fresh = await getNetworkSettings();
        if (!fresh || !("ok" in fresh) || !fresh.ok) {
          return;
        }
        const base = fresh;
        const saved = await saveNetworkSettings({
          proxy_enabled: base.proxy_enabled,
          proxy_url: base.proxy_url,
          cache_enabled: base.cache_enabled,
          cache_dir: nextCacheDir,
          cache_limit_mb: base.cache_limit_mb,
          tianditu_token: base.tianditu_token,
          asf_ssl_verify: base.asf_ssl_verify,
          ...(base.global_mode ? { global_mode: base.global_mode } : {}),
          ...(base.source_overrides ? { source_overrides: base.source_overrides } : {}),
        });
        if (saved && "ok" in saved && saved.ok) {
          setWelcomeCacheDir((saved.cache_dir || nextCacheDir).trim());
        }
      });
    } catch {
      // ignore picker cancellation
    }
  }, []);

  const handleResetWelcomeCacheDir = useCallback(async () => {
    try {
      await enqueueNetworkSettingsMutation(async () => {
        const fresh = await getNetworkSettings();
        if (!fresh || !("ok" in fresh) || !fresh.ok) {
          return;
        }
        const base = fresh;
        const saved = await saveNetworkSettings({
          proxy_enabled: base.proxy_enabled,
          proxy_url: base.proxy_url,
          cache_enabled: base.cache_enabled,
          cache_dir: "",
          cache_limit_mb: base.cache_limit_mb,
          tianditu_token: base.tianditu_token,
          asf_ssl_verify: base.asf_ssl_verify,
          ...(base.global_mode ? { global_mode: base.global_mode } : {}),
          ...(base.source_overrides ? { source_overrides: base.source_overrides } : {}),
        });
        if (saved && "ok" in saved && saved.ok) {
          setWelcomeCacheDir("");
          try {
            const refreshedSummary = await getCacheSummary();
            if (refreshedSummary && typeof refreshedSummary.cache_dir === "string") {
              setWelcomeDefaultCacheDir(refreshedSummary.cache_dir.trim());
            }
          } catch {
            // ignore
          }
        }
      });
    } catch {
      // ignore
    }
  }, []);
  const [paletteSessions, setPaletteSessions] = useState<AgentSessionSummary[]>([]);
  const [paletteWorkspaces, setPaletteWorkspaces] = useState<AgentWorkspace[]>([]);
  const [activeWorkspaceV2Id, setActiveWorkspaceV2Id] = useState<string | null>(null);
  const agentSessionManualOutputDirsRef = useRef<Map<string, string>>(new Map());
  const activeConfirmIds = downloadConfirmationDraft?.selectedProductIds ?? landsatDownloadRequest?.itemIds ?? null;
  const activeConfirmPrefill = downloadConfirmationDraft?.destinationPrefill ?? landsatDownloadRequest?.outputRoot ?? "";
  const activeConfirmBatchId =
    downloadConfirmationDraft?.sourceBatchId ?? landsatDownloadRequest?.batchContext.batch_id ?? null;
  const activeConfirmAllMatching = downloadConfirmationDraft?.selectionScope === "all_matching";
  const activeConfirmTrigger = downloadConfirmationDraft ?? landsatDownloadRequest ?? null;

  const buildExistingCheckItems = useCallback(
    (ids: readonly string[]): ExistingDownloadCheckItem[] => {
      if (ids.length === 0) return [];
      const liveByIdOrKey = new Map<string, SceneRow>();
      for (const row of scenesRef.current) {
        liveByIdOrKey.set(row.scene_id, row);
        if (row.product_key) liveByIdOrKey.set(row.product_key, row);
      }
      const agentWs =
        effectivePageRouteRef.current === "agent"
          ? peekAgentSessionWorkspaceState(activeAgentSessionIdRef.current)
          : null;
      return ids.map((id) => {
        const scene =
          liveByIdOrKey.get(id) ??
          checkedScenesRef.current.get(id) ??
          (agentWs ? findAgentSceneBatchOwner(agentWs, id)?.scene : undefined);
        const meta = (scene?.native_metadata ?? {}) as Record<string, unknown>;
        return {
          scene_id: scene?.scene_id || id,
          file_name: scene?.file_name || id,
          target_relpath:
            typeof meta.target_relpath === "string" && meta.target_relpath.trim()
              ? meta.target_relpath.trim()
              : null,
          expected_bytes:
            typeof scene?.file_size_remote === "number" && scene.file_size_remote > 0
              ? scene.file_size_remote
              : null,
        };
      });
    },
    [],
  );

  const checkExistingForPrecheck = useCallback(
    (
      items: ExistingDownloadCheckItem[],
      targetDir: string | null,
      options?: import("@/shell/api/types").ExistingDownloadPrecheckOptions,
    ) => defaultUnifiedClient.checkExistingDownloadedScenes(items, targetDir, options),
    [],
  );

  const {
    precheckResult: downloadPrecheckResult,
    precheckLoading: downloadPrecheckLoading,
    duplicateMatches: downloadDuplicateMatches,
    duplicatePolicy: downloadDuplicatePolicy,
    setDuplicatePolicy: setDownloadDuplicatePolicy,
    targetOutputDir: downloadTargetOutputDir,
    setTargetOutputDir: setDownloadTargetOutputDir,
    setGroupByTrackSubdir: setDownloadGroupByTrackSubdir,
    setSelectedIdsOverride: setDownloadPrecheckSelectedIdsOverride,
    setPredicateOverride: setDownloadPrecheckPredicateOverride,
    getLastCheckedTargetDir,
    resolveDownloadIdsAfterDuplicatePolicy,
  } = useDownloadPrecheck({
    activeConfirmTrigger,
    activeConfirmIds,
    activeConfirmPrefill,
    activeConfirmBatchId,
    activeConfirmAllMatching,
    isFixtureMode: isFixtureBackend(),
    buildCheckItems: buildExistingCheckItems,
    checkExisting: checkExistingForPrecheck,
  });

  const handleTriggerStandaloneCompanion = useCallback(async () => {
    if (standaloneCompanionBusy) return;
    const curCompanion = companionStateRef.current;
    const currentResId = activeResourceIdRef.current;
    const isS1 = isSentinel1OrbitApplicable(currentResId, productType || "SLC");
    const wantOrbit = isS1 && curCompanion.preciseOrbit;
    const wantDem = curCompanion.dem;
    const wantGacos = curCompanion.gacos;
    if (!wantOrbit && !wantDem && !wantGacos) return;

    let targetOutput = resolvePreferredDownloadDir({
      explicitDir:
        nonTemporaryOutputDir(downloadTargetOutputDir) ||
        nonTemporaryOutputDir(confirmedDownloadSettings?.outputRoot),
      defaultRoot:
        nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
        nonTemporaryOutputDir(storageRootPath),
    });
    if (!targetOutput) {
      const picked = await pickDirectory(
        translate("mapWorkbench.desktop.chooseTaskOutput"),
        readLastDownloadDir() || undefined,
      );
      if (!picked.ok || !picked.path?.trim()) return;
      targetOutput = picked.path.trim();
      rememberLastDownloadDir(targetOutput);
    }

    const allKnownById = new Map<string, SceneRow>();
    const allKnownScenes: SceneRow[] = [];
    const seenKnownIds = new Set<string>();
    for (const row of scenesRef.current) {
      allKnownById.set(row.scene_id, row);
      if (row.product_key) allKnownById.set(row.product_key, row);
      if (!seenKnownIds.has(row.scene_id)) {
        seenKnownIds.add(row.scene_id);
        allKnownScenes.push(row);
      }
    }
    for (const row of checkedScenesRef.current.values()) {
      if (!allKnownById.has(row.scene_id)) allKnownById.set(row.scene_id, row);
      if (row.product_key && !allKnownById.has(row.product_key)) allKnownById.set(row.product_key, row);
      if (!seenKnownIds.has(row.scene_id)) {
        seenKnownIds.add(row.scene_id);
        allKnownScenes.push(row);
      }
    }
    const targetScenes = Array.from(checkedSceneIds)
      .map((id) => allKnownById.get(id))
      .filter((s): s is SceneRow => Boolean(s));

    setStandaloneCompanionBusy(true);
    setDownloadDrawerOpen(true);
    const notes: string[] = [];
    const errors: string[] = [];
    try {
      if (wantOrbit && targetScenes.length > 0) {
        const orbitRes = await startOrbitDownloadSnapshot(
          targetOutput,
          targetScenes.slice(0, 100),
          targetScenes.slice(0, 100).map((s) => s.scene_id),
          sarDownloadPolicy?.max_concurrent_items ?? getTransferEnginePrefs().max_concurrent_tasks
        ).catch((e) => ({
          ok: false as const,
          error: e instanceof Error ? e.message : (e as { message_zh?: string })?.message_zh || String(e),
          code: (e as { code?: string })?.code ?? null,
          needs_account: (e as { needs_account?: AccountId })?.needs_account,
        }));
        if (orbitRes && orbitRes.ok) {
          notes.push(`精密轨道 (${targetScenes.length} 景)`);
        } else {
          const orbitErrObj = orbitRes as unknown as {
            needs_account?: AccountId;
            code?: string | null;
            error?: string;
          } | undefined;
          const inferredAccount =
            orbitErrObj?.needs_account ??
            resolveAccountActionFromError(
              { code: orbitErrObj?.code, message: orbitErrObj?.error },
              currentResId
            ).actionAccountId;
          if (inferredAccount) {
            notifyAccountAuthInvalidated(inferredAccount);
            try {
              window.sessionStorage?.setItem("eostage:companion-credential-notice", "1");
            } catch {
              // ignore storage errors
            }
            setDownloadDrawerOpen(false);
            setInlineLoginError({
              code: orbitErrObj?.code || "AUTH_REQUIRED",
              message_zh: orbitErrObj?.error || "请先配置数据服务账号凭据",
              retryable: false,
              needs_user_confirmation: false,
              needs_account: inferredAccount,
              companion_setup: true,
            } as TypedError & { companion_setup?: boolean });
            return;
          }
          errors.push(`精密轨道：${orbitErrObj?.error || "创建失败"}`);
        }
      }
      if (wantDem) {
        const demBbox = resolveAuxiliaryExtent(curCompanion.extentMode, workingAoi, targetScenes);
        if (demBbox) {
          const demRes = await runCompanionCop30DemWithPrompt(
            demBbox,
            targetOutput,
            () => {
              const msg = "已单独创建配套下载：30m 参考 DEM";
              setTaskOutcomeNotice({ tone: "neutral", text: msg });
              emitTopToast({ text: msg, tone: "success" });
            },
            {
              convertToWgs84Ellipsoid: curCompanion.demConvertToWgs84Ellipsoid ?? true,
              exportSarscape: curCompanion.demExportSarscape ?? true,
              allowExplicitBboxOverride:
                curCompanion.extentMode === "scene_coverage" ||
                curCompanion.extentMode === "redraw_on_map",
            },
          );
          if (demRes.ok) {
            notes.push("30m 参考 DEM");
          } else if (!demRes.prompted) {
            errors.push(`30m 参考 DEM：${demRes.error || "创建失败"}`);
          }
        } else {
          errors.push("30m 参考 DEM：请先确定研究区或勾选影像");
        }
      }
      if (wantGacos && targetScenes.length > 0) {
        const curBatchId = batchFor(currentResId)?.batch_id ?? displayedBatchRef.current;
        const gacosRes = await executeCompanionGacosRequest({
          outputRoot: targetOutput,
          batchId: curBatchId,
          itemIds: targetScenes.map((s) => s.scene_id),
          scenes: allKnownScenes,
          extentMode: curCompanion.extentMode,
          studyAreaName: aoiLabel,
          studyAreaGeometry: workingGeometry,
          studyAreaBbox: workingAoi,
        });
        if (gacosRes.ok) {
          notes.push(`GACOS (${gacosRes.requestGroupCount} 批)`);
        } else {
          const isMissingGacosEmail =
            gacosRes.error.includes("GACOS 接收邮箱") ||
            gacosRes.error.includes("GACOS_EMAIL_NOT_CONFIGURED");
          if (isMissingGacosEmail) {
            try {
              window.sessionStorage?.setItem("eostage:companion-credential-notice", "1");
            } catch {
              // ignore storage errors
            }
            setDownloadDrawerOpen(false);
            setInlineLoginError({
              code: "GACOS_EMAIL_NOT_CONFIGURED",
              message_zh: gacosRes.error,
              retryable: false,
              needs_user_confirmation: false,
              needs_account: "gacos",
              companion_setup: true,
            } as TypedError & { companion_setup?: boolean });
            return;
          }
          errors.push(`GACOS：${gacosRes.error}`);
        }
      }

      await taskOverviewSource.refreshNow().catch(() => {});
      if (notes.length > 0) {
        const msg = `已单独创建配套下载：${notes.join(" · ")}${errors.length > 0 ? `（部分失败：${errors.join("；")}）` : ""}`;
        setTaskOutcomeNotice({ tone: "neutral", text: msg });
        emitTopToast({ text: msg, tone: errors.length > 0 ? "neutral" : "success" });
      } else if (errors.length > 0) {
        const msg = `配套下载创建失败：${errors.join("；")}`;
        setTaskOutcomeNotice({ tone: "danger", text: msg });
        emitTopToast({ text: msg, tone: "danger" });
      }
    } finally {
      setStandaloneCompanionBusy(false);
    }
  }, [
    standaloneCompanionBusy,
    productType,
    downloadTargetOutputDir,
    confirmedDownloadSettings?.outputRoot,
    sarDownloadPolicy?.default_output_root,
    sarDownloadPolicy?.max_concurrent_items,
    storageRootPath,
    checkedSceneIds,
    workingAoi,
    workingGeometry,
    aoiLabel,
    batchFor,
    runCompanionCop30DemWithPrompt,
    taskOverviewSource,
    translate,
  ]);

  const handleOpenDataCatalog = useCallback((opts?: { geeOnly?: boolean }) => {
    setDataCatalogGeeOnly(Boolean(opts?.geeOnly));
    setDataCatalogOpen(true);
  }, []);

  const paletteV2WorkspaceIdsRef = useRef<Set<string>>(new Set());

  const refreshPaletteSessions = useCallback(async () => {
    if (isFixtureBackend()) return;
    const agent = getDesktopShellBridge()?.agent;
    try {
      const [list, wsV2List, legacyWsList] = await Promise.all([
        agent?.sessionsList ? agent.sessionsList().catch(() => []) : Promise.resolve([]),
        workspaceV2List(false).catch(() => []),
        agent?.workspacesList ? agent.workspacesList().catch(() => []) : Promise.resolve([]),
      ]);
      paletteSessionsRef.current = list;
      setPaletteSessions(list);
      const v2Mapped = wsV2List.map((item) => ({
        workspace_id: item.workspace.workspace_id,
        name: item.workspace.name,
        folder: item.workspace.root_dir ?? item.workspace.scratch_root ?? null,
        created_at: item.workspace.created_at,
      }));
      const v2Ids = new Set(v2Mapped.map((w) => w.workspace_id));
      paletteV2WorkspaceIdsRef.current = v2Ids;
      const legacyOnly = legacyWsList.filter((w) => !v2Ids.has(w.workspace_id));
      setPaletteWorkspaces([...v2Mapped, ...legacyOnly]);
      const activeV2 = wsV2List.find((item) => item.active)?.workspace.workspace_id ?? null;
      setActiveWorkspaceV2Id(activeV2);
    } catch {
      // ignore transient reload failures
    }
  }, []);

  const resolveAgentSessionDefaultOutputRoot = useCallback(
    (sessionId: string | null): string => {
      if (sessionId) {
        const manualRemembered = nonTemporaryOutputDir(agentSessionManualOutputDirsRef.current.get(sessionId));
        if (manualRemembered) return manualRemembered;
        const sess = paletteSessions.find((s) => s.session_id === sessionId);
        const remembered = nonTemporaryOutputDir(sess?.remembered_output_dir);
        if (remembered) return remembered;
        if (sess?.workspace_id) {
          const ws = paletteWorkspaces.find((w) => w.workspace_id === sess.workspace_id);
          const wsDir = nonTemporaryOutputDir(ws?.folder);
          if (wsDir) return wsDir;
        }
      }
      return (
        nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
        nonTemporaryOutputDir(storageRootPath)
      );
    },
    [paletteSessions, paletteWorkspaces, sarDownloadPolicy?.default_output_root, storageRootPath],
  );

  useEffect(() => {
    void refreshPaletteSessions();
    const handleSync = () => {
      void refreshPaletteSessions();
    };
    const unsubscribeSessions = subscribeSessionsChanged(handleSync);
    const unsubscribeHostWorkspace = subscribeDesktopHostEvent("agent:workspace-sync", handleSync);
    if (typeof window !== "undefined") {
      window.addEventListener("agent:workspace-sync", handleSync);
    }
    return () => {
      unsubscribeSessions();
      unsubscribeHostWorkspace();
      if (typeof window !== "undefined") {
        window.removeEventListener("agent:workspace-sync", handleSync);
      }
    };
  }, [refreshPaletteSessions, agentOpenSessionId, agentActivity.liveRunIds.length]);

  const activeSessionKey = agentOpenSessionId ?? agentSessionMemory.recall() ?? null;
  const sessionRunStatuses = useMemo(() => {
    const map: Record<string, string> = {};
    for (const s of paletteSessions) {
      if (s.last_run_status) {
        map[s.session_id] = s.last_run_status;
      }
    }
    if (activeSessionKey && agentActivity.liveRunIds.length > 0) {
      map[activeSessionKey] = "running";
    }
    return map;
  }, [paletteSessions, activeSessionKey, agentActivity.liveRunIds.length]);

  const activeSessionRunStatus = useMemo(() => {
    if (agentActivity.liveRunIds.length > 0) return "running";
    if (!activeSessionKey) return null;
    return sessionRunStatuses[activeSessionKey] ?? null;
  }, [agentActivity.liveRunIds.length, activeSessionKey, sessionRunStatuses]);

  const commandPaletteLocalPaths = useMemo(() => {
    const entries: Array<{ id: string; title: string; path: string; source?: string }> = [];
    const seen = new Set<string>();
    const addDir = (id: string, title: string, rawPath?: string | null, source?: string) => {
      const trimmed = (rawPath || "").trim();
      if (!trimmed || seen.has(trimmed)) return;
      seen.add(trimmed);
      entries.push({ id, title, path: trimmed, source });
    };
    addDir("storage-root", "默认下载保存目录", sarDownloadPolicy?.default_output_root || storageRootPath, "Storage");
    return entries;
  }, [sarDownloadPolicy?.default_output_root, storageRootPath]);



  useEffect(() => {
    if (!workingAoi || !workingGeometry || !aoiLabel) return;
    const trimmed = aoiLabel.trim();
    if (
      !trimmed ||
      trimmed === translate("mapWorkbench.desktop.globalView") ||
      trimmed === translate("mapWorkbench.desktop.drawnRectangle") ||
      trimmed === translate("mapWorkbench.desktop.drawnPolygon") ||
      trimmed === translate("mapWorkbench.desktop.mapSelectedExtent")
    ) {
      return;
    }
    saveAoiSearchHistory({
      label: trimmed,
      bbox: workingAoi,
      geometry: workingGeometry,
      authoritySource: "working_aoi",
    });
  }, [workingAoi, workingGeometry, aoiLabel, translate]);

  const currentTitleIcon = useMemo(() => {
    switch (route) {
      case "agent":
        return <MessageSquare className="h-4 w-4 text-sp-text-secondary" />;
      case "history":
        return <History className="h-4 w-4 text-sp-text-secondary" />;
      case "workbench":
        return <MapIcon className="h-4 w-4 text-sp-text-secondary" />;
      case "insar":
        return <InsarFringesIcon className="h-4 w-4 text-sp-text-secondary" />;
      case "downloads":
        return <DownloadIcon className="h-4 w-4 text-sp-text-secondary" />;
      case "plugins":
        return <Blocks className="h-4 w-4 text-sp-text-secondary" />;
      case "settings":
        return <SettingsIcon className="h-4 w-4 text-sp-text-secondary" />;
    }
  }, [route]);

  const activeWorkspace = useMemo(() => {
    if (activeWorkspaceV2Id) {
      const v2Active = paletteWorkspaces.find((w) => w.workspace_id === activeWorkspaceV2Id);
      if (v2Active) return v2Active;
    }
    const sessId = agentOpenSessionId ?? activeAgentSessionId;
    if (sessId) {
      const sess = paletteSessions.find((s) => s.session_id === sessId);
      if (sess?.workspace_id) {
        return paletteWorkspaces.find((w) => w.workspace_id === sess.workspace_id) ?? null;
      }
    }
    return null;
  }, [activeAgentSessionId, activeWorkspaceV2Id, agentOpenSessionId, paletteSessions, paletteWorkspaces]);

  const [insarReportedRoots, setInsarReportedRoots] = useState<readonly string[]>([]);
  const [preloadedProjectRoots, setPreloadedProjectRoots] = useState<readonly string[]>([]);
  const [activeInsarWorkspaceDir, setActiveInsarWorkspaceDir] = useState<string | null>(null);

  // Cold map-route preload of persisted InSAR project roots so project-only
  // pending_reattach CF-grid layers restore before visiting the InSAR page.
  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const list = await listInsarProjects();
        if (!active || !Array.isArray(list)) return;
        const roots = list
          .map((item) => item?.root_dir?.trim())
          .filter((dir): dir is string => Boolean(dir));
        setPreloadedProjectRoots((prev) => {
          if (prev.length === roots.length && prev.every((v, i) => v === roots[i])) {
            return prev;
          }
          return roots;
        });
      } catch {
        // Non-fatal in non-Tauri or unit-test environments without project registry.
      }
    })();
    return () => {
      active = false;
    };
  }, []);
  const handleInsarWorkspaceRootsChange = useCallback(
    (roots: readonly string[], activeWsDir: string | null) => {
      setInsarReportedRoots((prev) => {
        if (prev.length === roots.length && prev.every((v, i) => v === roots[i])) {
          return prev;
        }
        return roots;
      });
      setActiveInsarWorkspaceDir((prev) => (prev === activeWsDir ? prev : activeWsDir));
    },
    [],
  );

  const cfGridAuthorizedWorkspaceDirs = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    const push = (raw: string | null | undefined) => {
      const trimmed = raw?.trim();
      if (!trimmed || seen.has(trimmed)) return;
      seen.add(trimmed);
      out.push(trimmed);
    };
    push(activeWorkspace?.folder);
    push(insarMapOverlay?.workspaceDir);
    push(activeInsarWorkspaceDir);
    for (const r of insarReportedRoots) {
      push(r);
    }
    for (const r of preloadedProjectRoots) {
      push(r);
    }
    for (const ws of paletteWorkspaces) {
      push(ws.folder);
    }
    return out;
  }, [
    activeInsarWorkspaceDir,
    activeWorkspace?.folder,
    insarMapOverlay?.workspaceDir,
    insarReportedRoots,
    paletteWorkspaces,
    preloadedProjectRoots,
  ]);

  const cfGridMapWorkspaceDir = useMemo(() => {
    const ws = activeWorkspace?.folder?.trim();
    if (ws) return ws;
    const legacy = insarMapOverlay?.workspaceDir?.trim();
    if (legacy) return legacy;
    for (const w of paletteWorkspaces) {
      const f = w.folder?.trim();
      if (f) return f;
    }
    for (const r of preloadedProjectRoots) {
      const f = r.trim();
      if (f) return f;
    }
    return null;
  }, [activeWorkspace?.folder, insarMapOverlay?.workspaceDir, paletteWorkspaces, preloadedProjectRoots]);

  const cfGridWorkspaceDir = cfGridMapWorkspaceDir;

  const cfGridInspection = useCfGridInspection({
    mapWorkspaceId: "manual",
    currentMapWorkspaceDir: cfGridMapWorkspaceDir,
    currentInsarWorkspaceDir: activeInsarWorkspaceDir,
    authorizedWorkspaceDirs: cfGridAuthorizedWorkspaceDirs,
  });

  const cfGridTakesMapClicksRef = useRef(false);
  cfGridTakesMapClicksRef.current =
    cfGridInspection.inspectActive || cfGridInspection.pickingTransectEndpoint !== null;

  const cfDrawerVisible = Boolean(
    cfGridInspection.drawerOpen &&
      cfGridInspection.activeTarget &&
      cfGridInspection.activeSource,
  );

  // Centrally enforce mutual exclusion: whenever CF inspection or transect picking
  // becomes active from either Map Workbench or Module 05, release legacy inspection.
  useEffect(() => {
    if (cfGridInspection.inspectActive || cfGridInspection.pickingTransectEndpoint !== null) {
      setInsarMapInspectMode("off");
    }
  }, [cfGridInspection.inspectActive, cfGridInspection.pickingTransectEndpoint]);

  const handleSelectCfGridInspectSource = useCallback(
    (sel: Parameters<NonNullable<React.ComponentProps<typeof InsarCfGridMountPanel>["onSelectInspectSource"]>>[0]) => {
      if (sel && sel.source.kind === "cf_grid") {
        setInsarMapInspectMode("off");
        cfGridInspection.selectTarget({
          workspaceDir: sel.workspaceDir,
          cfGridRelPath: sel.source.cfGridRelPath,
          layerId: sel.layerId,
          ownerContext: "map",
          displayName: sel.entry?.display_name,
          entry: sel.entry,
          overlay: sel.overlay,
        });
      } else {
        cfGridInspection.selectTarget(null);
      }
    },
    [cfGridInspection.selectTarget],
  );

  const handleNavigateToMapFromInsar = useCallback(() => {
    setDownloadDrawerOpen(false);
    navigate("workbench");
  }, [navigate]);

  const handleCfGridFocusBounds = useCallback((bbox: Bbox) => {
    setInsarMapFocusRequest((prev) => ({ bbox, nonce: (prev?.nonce ?? 0) + 1 }));
  }, []);

  const catalogWorkspaceId = useMemo(() => {
    if (effectivePageRoute === "agent") {
      const sessId = agentOpenSessionId ?? activeAgentSessionId;
      if (sessId) {
        const sess = paletteSessions.find((s) => s.session_id === sessId);
        const boundWsId = sess?.workspace_id?.trim();
        if (boundWsId) return boundWsId;
      }
    }
    return activeWorkspace?.workspace_id ?? activeWorkspaceV2Id ?? null;
  }, [
    effectivePageRoute,
    agentOpenSessionId,
    activeAgentSessionId,
    paletteSessions,
    activeWorkspace?.workspace_id,
    activeWorkspaceV2Id,
  ]);

  useEffect(() => {
    if (newChatNonce > 0) {
      void syncActiveWorkspaceV2ForSession(null);
    }
  }, [newChatNonce]);

  const handleSelectWorkspace = useCallback(
    async (workspaceId: string) => {
      const agent = getDesktopShellBridge()?.agent;
      if (paletteV2WorkspaceIdsRef.current.has(workspaceId)) {
        try {
          await workspaceV2SelectActive(workspaceId);
          setActiveWorkspaceV2Id(workspaceId);
          if (typeof window !== "undefined") {
            window.dispatchEvent(new Event("agent:workspace-sync"));
          }
        } catch {
          setTaskOutcomeNotice({
            tone: "danger",
            text: translate("shell.sessions.workspaceCreateFailed"),
          });
          return;
        }
      }
      const wsSessions = paletteSessions.filter((s) => s.workspace_id === workspaceId);
      if (wsSessions.length > 0) {
        const latest = [...wsSessions].sort((a, b) =>
          (b.updated_at || "").localeCompare(a.updated_at || "")
        )[0];
        handleOpenSessionFromNav(latest.session_id);
        return;
      }
      if (agent?.sessionsCreate) {
        try {
          const created = await agent.sessionsCreate(null, workspaceId);
          notifySessionsChanged();
          void refreshPaletteSessions();
          handleOpenSessionFromNav(created.session_id);
          return;
        } catch {
          setTaskOutcomeNotice({
            tone: "danger",
            text: translate("shell.sessions.workspaceCreateFailed"),
          });
          return;
        }
      }
      navigate("agent");
    },
    [handleOpenSessionFromNav, navigate, paletteSessions, refreshPaletteSessions, translate]
  );

  const handleCreateWorkspace = useCallback(async () => {
    const agent = getDesktopShellBridge()?.agent;
    try {
      const defaultRoot =
        nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
        nonTemporaryOutputDir(storageRootPath) ||
        null;
      const pickedDir = await workspaceV2PickDirectory(
        translate("agent.workspaceV2.rootDirLabel"),
        defaultRoot,
      );
      if (!pickedDir) return;
      const baseName = translate("shell.sessions.defaultWorkspace");
      const existingNames = new Set(paletteWorkspaces.map((w) => w.name.trim()));
      let uniqueName = baseName;
      let suffix = 2;
      while (existingNames.has(uniqueName)) {
        uniqueName = `${baseName} ${suffix}`;
        suffix += 1;
      }
      const createdDetail = await workspaceV2Create({
        name: uniqueName,
        root_dir: pickedDir,
      });
      const activeDetail = await workspaceV2SelectActive(createdDetail.workspace.workspace_id);
      const mapped: AgentWorkspace = {
        workspace_id: activeDetail.workspace.workspace_id,
        name: activeDetail.workspace.name,
        folder: activeDetail.workspace.root_dir ?? activeDetail.workspace.scratch_root ?? null,
        created_at: activeDetail.workspace.created_at,
      };
      setActiveWorkspaceV2Id(mapped.workspace_id);
      setPaletteWorkspaces((prev) => [
        mapped,
        ...prev.filter((w) => w.workspace_id !== mapped.workspace_id),
      ]);
      if (typeof window !== "undefined") {
        window.dispatchEvent(new Event("agent:workspace-sync"));
      }
      if (agent?.sessionsCreate) {
        const sess = await agent.sessionsCreate(null, mapped.workspace_id);
        notifySessionsChanged();
        await refreshPaletteSessions();
        handleOpenSessionFromNav(sess.session_id);
        return;
      }
      notifySessionsChanged();
      await refreshPaletteSessions();
      navigate("agent");
    } catch {
      setTaskOutcomeNotice({
        tone: "danger",
        text: translate("shell.sessions.workspaceCreateFailed"),
      });
    }
  }, [
    handleOpenSessionFromNav,
    navigate,
    paletteWorkspaces,
    refreshPaletteSessions,
    sarDownloadPolicy?.default_output_root,
    storageRootPath,
    translate,
  ]);

  return (
    <div
      data-ui-smoke-workbench="true"
      className="relative sp-modern sp-quiet-window-shell flex h-screen w-screen flex-col overflow-hidden bg-sp-canvas text-sp-text"
      style={
        {
          "--sp-font-size": `${shellFontSize}px`,
          "--sp-font-scale": String(Number((shellFontSize / DEFAULT_SHELL_FONT_SIZE).toFixed(4))),
        } as React.CSSProperties
      }
    >
      <DesktopWindowResizeHandles />
      {/* 1. 桌面端原生 Titlebar (去重顶栏：左上下文对象 + 中居中 ⌘K 检索栏 + 右状态胶囊与工作区切换器) */}
      <DesktopTitlebar
        leadingBadge={
          isFixtureBackend() ? (
            <span className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2 py-0.5 text-xs font-medium text-sp-warning-text">
              DEV
            </span>
          ) : null
        }
        unreadCount={effectiveBellUnreadCount}
        notifications={notificationState.items}
        unreadIds={notificationState.unreadIds}
        onNotificationClick={handleNotificationClick}
        onMarkAllRead={handleMarkAllNotificationsRead}
        sidebarExpanded={sidebarExpanded}
        onToggleSidebar={toggleSidebarExpanded}
        activeRoute={route}
        contextSubtitle={contextSubtitle}
        canGoBack={canGoBack}
        canGoForward={canGoForward}
        onGoBack={handleNavBack}
        onGoForward={handleNavForward}
        onNavigate={handleRailNavigate}
        onStartNewChat={handleStartNewChat}
        onOpenDataCatalog={() => handleOpenDataCatalog()}
        onOpenCommandPalette={() => setCommandPaletteOpen(true)}
        aoiSummary={aoiSummaryText}
        onOpenAoiModal={() => {
          adminModalCallerRef.current = useAgentTopbarAoi ? "agent" : "workbench";
          setShowAdminModal(true);
        }}
        onClearAoi={
          useAgentTopbarAoi
            ? (agentEffectiveAoi || agentEffectiveScenes.length > 0 ? handleAgentClearAoi : undefined)
            : (workingAoi || scenes.length > 0 || syncedAgentLayers.length > 0 ? handleClearAoi : undefined)
        }
        activeDownloadCount={activeDownloadCount}
        downloadTasks={c1Tasks}
        onOpenDownloadCenter={() => navigate("downloads")}
        onOpenDownloadDrawer={(taskId?: string) => {
          if (taskId) {
            setDrawerFocusTask((prev) => ({ taskId, nonce: (prev?.nonce ?? 0) + 1 }));
          }
          setDownloadDrawerOpen(true);
        }}
        availableUpdate={availableTitlebarUpdate}
        updateNotificationUnread={hasUnreadUpdateNotice}
        updateInstallBusy={Boolean(
          updateInstallBusyVersion &&
            availableTitlebarUpdate?.latest_version &&
            normalizeVersionTag(availableTitlebarUpdate.latest_version) === updateInstallBusyVersion
        )}
        updateDownloadProgress={updateDownloadProgress}
        updateInstallStatus={
          availableTitlebarUpdate?.latest_version
            ? (updateInstallStatuses[normalizeVersionTag(availableTitlebarUpdate.latest_version)] ??
              null)
            : null
        }
        onOpenUpdateDialog={(upd) => {
          markUpdateNotificationRead(upd.latest_version);
          setUpdateDialogOpen(true);
        }}
        newChat={
          route !== "settings" && effectivePageRoute === "agent" && !sidebarExpanded
            ? {
                enabled: hasActiveAgentSession,
                onClick: handleStartNewChat,
              }
            : undefined
        }
        workbenchPanelToggles={
          route !== "settings" && effectivePageRoute === "workbench"
            ? (manualPanelToggles ?? undefined)
            : undefined
        }
        panelToggle={
          route !== "settings" && effectivePageRoute === "agent"
            ? {
                open: agentPanelOpen,
                onToggle: () => setAgentPanelOpen((prev) => !prev),
                sceneCount: agentTitlebarSceneCount,
              }
            : undefined
        }
      />

      {/* 2. 主体工作区架构 (EOStage Desktop Edge-to-Edge Split: 240px Sidebar + Pure White Main Canvas) */}
      <div className="flex flex-1 min-h-0 flex-row overflow-hidden">
        <DesktopActivityRail
          activeRoute={route}
          onNavigate={handleRailNavigate}
          downloadsAlert={activeDownloadCount > 0}
          onOpenDownloads={() => navigate("downloads")}
          onOpenDataCatalog={() => handleOpenDataCatalog()}
          onOpenCommandPalette={() => setCommandPaletteOpen(true)}
          dataCatalogOpen={dataCatalogOpen}
          activeDataSourceLabel={activeRailSourceLabel || null}
          onOpenSettingsCategory={(cat) => {
            setSettingsCategory(cat);
            navigate("settings");
          }}
          settingsCategory={settingsCategory}
          onSettingsCategoryChange={setSettingsCategory}
          onCloseSettings={handleCloseSettings}
          dark={dark}
          onToggleDark={onToggleDark}
          expanded={sidebarExpanded}
          onToggleExpanded={toggleSidebarExpanded}
          sidebarWidth={sidebarWidth}
          onSidebarWidthChange={setSidebarWidth}
          onNewChat={handleStartNewChat}
          onOpenSession={handleOpenSessionFromNav}
          activeSessionId={agentOpenSessionId ?? agentSessionMemory.recall()}
          activeSessionRunStatus={activeSessionRunStatus}
          sessionRunStatuses={sessionRunStatuses}
          sessionsRefreshKey={`${agentOpenSessionId ?? ""}|${activeSessionTitle ?? ""}`}
          fontSize={shellFontSize}
          onFontSizeChange={changeShellFontSize}
          unreadCount={effectiveBellUnreadCount}
          notifications={notificationState.items}
          unreadIds={notificationState.unreadIds}
          onNotificationClick={handleNotificationClick}
          onMarkAllRead={handleMarkAllNotificationsRead}
          onClearRead={handleClearReadNotifications}
          onInboxOpenChange={setInboxDrawerOpen}
          availableUpdate={availableTitlebarUpdate}
          updateNotificationUnread={hasUnreadUpdateNotice}
          updateInstallBusy={Boolean(
            updateInstallBusyVersion &&
              availableTitlebarUpdate?.latest_version &&
              normalizeVersionTag(availableTitlebarUpdate.latest_version) === updateInstallBusyVersion
          )}
          updateDownloadProgress={updateDownloadProgress}
          onOpenUpdateDialog={(upd) => {
            markUpdateNotificationRead(upd.latest_version);
            setUpdateDialogOpen(true);
          }}
          accountStatus={eostageAccount}
          onOpenLogin={() => setEostageLoginOpen(true)}
          onOpenBilling={(tab) => setEostageBillingState({ open: true, tab: tab ?? "balance" })}
          onRefreshAccount={() => {
            if (refreshingAccountRef.current) return;
            refreshingAccountRef.current = true;
            void eostageAccountStatus(true)
              .then((st) => {
                if (!accountSectionMountedRef.current) return;
                setEostageAccount(st);
                void syncOfficialModels().catch(() => {});
                notifyChannelsChanged();
              })
              .catch(() => {})
              .finally(() => {
                refreshingAccountRef.current = false;
              });
          }}
          onLogoutAccount={() => {
            resetOfficialModelSync();
            void eostageAccountLogout()
              .then((next) => {
                setEostageAccount(next);
                notifyEOStageAccountChanged();
                notifyChannelsChanged();
              })
              .catch(() => {});
          }}
          onReplayOnboarding={startGuidedTour}
          onReplayWelcome={() => setWelcomeOnboardingOpen(true)}
          onCheckAppUpdate={runCoordinatedUpdateCheck}
          onUpdateChecked={(res) => {
            if (shouldRecordUpdateCheckCooldown(res.status)) {
              setLatestUpdateResult(res);
              writeLastUpdateCheckAt(Date.now());
            }
          }}
          onStartAppUpdate={(res) => {
            setLatestUpdateResult(res);
            setSkippedUpdateVersion(null);
            writeSkippedUpdateVersion(null);
            markUpdateNotificationRead(res.latest_version);
            setUpdateDialogOpen(true);
            if (canInstallInApp(res)) {
              void startAppUpdateInstall(res);
            }
          }}
        />

        {/* 内容区（浮起式四圆角纯白主画布 + 左侧层叠边缘阴影） */}
        <div
          data-testid="eo-workspace-island"
          className="sp-quiet-main-plane relative flex flex-1 min-w-0 flex-col overflow-hidden bg-sp-surface"
        >
          {/* 非阻塞可关闭 TaskRef 提示条 (P0-7) */}
          {taskWarning && (
            <div className="absolute top-2 left-1/2 -translate-x-1/2 z-[1100] flex items-center gap-2 rounded-sp-md border border-sp-warning-text/30 bg-sp-warning-bg px-3.5 py-1.5 text-xs text-sp-warning-text shadow-overlay">
              <AlertCircle className="h-4 w-4 shrink-0 text-sp-warning-text" />
              <span>{taskWarning}</span>
              <button
                type="button"
                onClick={() => setTaskWarning(null)}
                className="ml-2 text-sp-warning-text hover:opacity-75 cursor-pointer"
                aria-label={translate("mapWorkbench.conditions.dismissNotice")}
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          {/* 按路由装载页面 */}
          {!workbenchMountReady && (
            <div className="flex flex-1 min-w-0 h-full overflow-hidden bg-sp-surface" aria-hidden="true" />
          )}
          {workbenchMountReady && effectivePageRoute === "agent" && (
            <div className={cn("flex flex-1 min-w-0 h-full overflow-hidden", route === "settings" && "hidden")}>
              <DesktopAgentWorkbench
                sidebarWidth={sidebarExpanded ? sidebarWidth : 52}
                suppressReadinessCallout={welcomeOnboardingOpen || guidedTourPromptOpen || guidedTourOpen}
                defaultDownloadDir={nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) || nonTemporaryOutputDir(storageRootPath)}
                sourceNames={agentSourceNames}
                workbenchAoi={agentEffectiveAoi}
                aoiLabel={agentEffectiveAoiLabel}
                timeRange={null}
                sourceId={agentEffectiveSourceId}
                agentTasks={c1Tasks}
                refreshAgentTasks={async () => {
                  await taskOverviewSource.refreshNow();
                  const lastErr = taskOverviewSource.getLastError();
                  if (lastErr !== null && lastErr !== undefined) {
                    throw lastErr;
                  }
                  const latest = taskOverviewSource.getLatest();
                  if (latest === null) {
                    throw new Error(translate("mapWorkbench.desktop.refreshTasksFailed"));
                  }
                  return latest;
                }}
                openSessionId={agentOpenSessionId ?? agentSessionMemory.recall()}
                newChatNonce={newChatNonce}
                onActiveSessionChange={handleAgentActiveSessionChangeIsolated}
                onSessionCreatedSnapshot={handleAgentSessionCreatedSnapshot}
                onAgentSessionTruncated={handleAgentSessionTruncated}
                onAgentSearchSettled={handleAgentSearchSettled}
                onAgentSessionBatchSettled={handleAgentSessionBatchSettled}
                onAgentActivityChange={handleAgentActivityChange}
                onActivityChanged={refreshAgentActivityStatus}
                onStopAllEvent={handleStopAllEvent}
                onTaskAction={async (taskId, rev, action) => {
                  if (!isFixtureBackend()) {
                    await taskActionRunner.run(taskId, action, rev);
                    await taskOverviewSource.refreshNow();
                  }
                }}
                onActiveSessionTitleChange={(title) => {
                  setActiveSessionTitle(title);
                }}
                onViewOnMap={() => {
                  setAgentPanelOpen(true);
                }}
                onUpdateWorkbenchAoi={handleAgentUpdateAoi}
                onOpenDownloadCenter={(taskId?: string) => {
                  if (taskId) setDrawerFocusTask((prev) => ({ taskId, nonce: (prev?.nonce ?? 0) + 1 }));
                  setDownloadDrawerOpen(true);
                }}
                onOpenSettings={(cat) => {
                  if (cat) setSettingsCategory((cat === "accounts" ? "auth" : cat) as SettingsCategory);
                  navigate("settings");
                }}
                onDrawRectRequest={() => {
                  setAgentPanelOpen(true);
                  setDrawMode("rect");
                  setDrawActive(true);
                }}
                onLocateAdminBoundary={() => {
                  adminModalCallerRef.current = "agent";
                  setShowAdminModal(true);
                }}
                panelOpen={agentPanelOpen}
                onPanelOpenChange={setAgentPanelOpen}
                scenes={agentEffectiveScenes}
                batchTotalCount={agentEffectiveBatchTotalCount}
                focusBoundsRequest={agentFocusBoundsRequest}
                rowStates={agentEffectiveRowStates}
                selectedSceneId={agentEffectiveSelectedSceneId}
                onSelectScene={handleAgentSelectScene}
                checkedSceneIds={agentIsIsolated ? agentCheckedSceneIds : new Set()}
                onToggleCheckScene={handleToggleCheckScene}
                onToggleCheckAll={handleToggleCheckAll}
                onRowAction={handleRowAction}
                creatingItemIds={
                  agentIsIsolated
                    ? new Set(
                        Array.from(creatingItemIds).filter((id) =>
                          agentEffectiveScenes.some(
                            (sc) => sc.scene_id === id || sc.product_key === id
                          )
                        )
                      )
                    : new Set()
                }
                onDownloadChecked={handleDownloadChecked}
                downloadBusy={agentIsIsolated ? downloadBusy : false}
                workingGeometry={agentEffectiveGeometry}
                geodataRasterOverlay={null}
                batchId={agentEffectiveBatchId}
                sessionBatches={agentIsIsolated ? (agentWorkspaceForActiveSession?.batches ?? []) : []}
                activeBatchFilter={agentIsIsolated ? (agentWorkspaceForActiveSession?.activeBatchFilter ?? "all") : "all"}
                clearedEventSeq={agentIsIsolated ? (agentWorkspaceForActiveSession?.clearedEventSeq ?? null) : null}
                layersClearNonce={agentLayersClearNonce}
                onSelectBatchFilter={agentIsIsolated ? handleSelectAgentBatchFilter : undefined}
                onOpenInMapWorkbench={handleOpenAgentInMapWorkbench}
                onSyncWorkingAoi={handleAgentSyncWorkingAoi}
                pendingWorkbenchHandoff={effectivePendingWorkbenchHandoff}
                onDismissWorkbenchHandoff={handleDismissWorkbenchHandoff}
                onCancelWorkbenchHandoff={handleCancelWorkbenchHandoff}
                onRestoreWorkbenchHandoff={handleRestoreWorkbenchHandoff}
                onActivateWorkbenchHandoff={handleActivateAgentHandoff}
                manualWorkbenchHandoffAvailability={smartManualWorkbenchHandoffAvailability}
                onPullFromManualWorkbench={handlePullManualWorkbenchIntoAgent}
                drawMode={drawMode}
                drawActive={drawActive}
                onDrawModeChange={setDrawMode}
                onDrawActiveChange={setDrawActive}
                onClearLayers={handleAgentClearAoi}
                onRectDraw={(bbox) => void handleAgentRectDraw(bbox)}
                onPolygonDraw={handleAgentPolygonDraw}
                onPointDraw={(lat, lng) => void handleAgentPointDraw(lat, lng)}
                mapLayerKey={mapLayerKey}
                onMapLayerChange={setMapLayerKey}
                mapGlobeMode={mapGlobeMode}
                onMapGlobeModeChange={setMapGlobeMode}
                mapTerrainEnabled={mapTerrainEnabled}
                onMapTerrainEnabledChange={setMapTerrainEnabled}
                mapPlaceLabelMode={mapPlaceLabelMode}
                onMapPlaceLabelModeChange={setMapPlaceLabelMode}
                mapWorldBoundaryEnabled={mapWorldBoundaryEnabled}
                onMapWorldBoundaryEnabledChange={setMapWorldBoundaryEnabled}
                tiandituToken={tiandituToken}
                onOpenTileDownloadWorkbench={handleOpenTileDownloadWorkbench}
                forcedSubscene={
                  import.meta.env.DEV && (window.location.hash.includes("subscene=") || window.location.search.includes("subscene="))
                    ? (((window.location.hash.includes("subscene=") ? window.location.hash : window.location.search).split("subscene=")[1]?.split("&")[0]?.split("#")[0]) as any)
                    : null
                }
              />
            </div>
          )}

          {effectivePageRoute === "history" && (
            <div className={cn("flex flex-1 min-w-0 h-full overflow-hidden", route === "settings" && "hidden")}>
              <LazyChunkErrorBoundary>
                <Suspense fallback={<LazySurfaceFallback />}>
                  <AgentHistoryPage
                    onOpenSession={(sessionId) => {
                      setAgentOpenSessionId(sessionId);
                      agentSessionMemory.remember(sessionId);
                      setHasActiveAgentSession(true);
                      handleAgentActiveSessionChangeIsolated(sessionId);
                      navigate("agent");
                    }}
                    onSessionDeleted={(deletedId) => {
                      if (agentOpenSessionId === deletedId) {
                        setAgentOpenSessionId(null);
                      }
                      if (agentSessionMemory.recall() === deletedId) {
                        agentSessionMemory.clear();
                        setHasActiveAgentSession(false);
                      }
                      // Release unifiedMapLayerStore and per-session caches for the deleted session.
                      // Only remove this Agent session's namespaced view-state keys so Map Workbench
                      // state is never wiped and `agent-all:${deletedId}` never leaks.
                      unifiedMapLayerStore.resetWorkspace(`agent:${deletedId}`);
                      dropAgentSessionWorkspaceCache(deletedId);
                      removeResultBatchViewStatesByPrefix(`agent:${deletedId}:`);
                      removeResultBatchViewState(agentMergedBatchViewKey(deletedId));
                      knownReferenceKeysBySessionRef.current.delete(deletedId);
                      syncedBatchIdsBySessionRef.current.delete(deletedId);
                      if (activeAgentSessionIdRef.current === deletedId) {
                        setAgentSessionWorkspace(null);
                      }
                    }}
                  />
                </Suspense>
              </LazyChunkErrorBoundary>
            </div>
          )}

          {effectivePageRoute === "downloads" && (
            <div className={cn("flex flex-1 min-w-0 h-full overflow-hidden", route === "settings" && "hidden")}>
              <LazyChunkErrorBoundary>
                <Suspense fallback={<LazySurfaceFallback />}>
                  <DownloadCenterPage
                    tasks={c1Tasks}
                    onOpenFolder={handleOpenTaskOutput}
                    onHistoricalMutationApplied={() => taskOverviewSource.refreshNow()}
                    newTaskPolicy={sarDownloadPolicy ? { concurrency: sarDownloadPolicy.max_concurrent_items,
                      layout: sarDownloadPolicy.organize_by_product ? "sar_dataset_processing" : "direct" } : null}
                    defaultOutputRoot={
                      nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                      nonTemporaryOutputDir(storageRootPath)
                    }
                    pendingPreparations={visiblePendingDownloadPreparations}
                    onDismissPreparation={(id) => setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== id))}
                    onConfigureAccount={(accountId) => {
                      dispatchPendingAccountCardFocus(accountId);
                      setSettingsCategory("auth");
                      navigate("settings");
                    }}
                    onInstallRuntimeComponents={handleOpenRuntimePromptFromTask}
                    onNavigateToWorkbench={() => navigate("workbench")}
                  />
                </Suspense>
              </LazyChunkErrorBoundary>
            </div>
          )}

          {workbenchMountReady && (
            <div
              data-testid="map-workbench-page"
              className={cn("relative flex flex-1 min-w-0 h-full overflow-hidden flex-col", (route === "settings" || effectivePageRoute !== "workbench") && "hidden")}
            >
              {/* Failover Banner */}
              {failoverBanner && (
                <div
                  data-testid="failover-notice-banner"
                  className="shrink-0 px-3.5 py-2.5 bg-sp-warning-bg border-b border-sp-line flex items-center justify-between gap-3 text-xs text-sp-text animate-in fade-in duration-150"
                >
                  <div className="flex items-center gap-2 min-w-0 flex-1">
                    <AlertTriangle className="h-4 w-4 text-sp-warning-text shrink-0" />
                    <span className="font-medium leading-tight">
                      {failoverBanner.message}
                    </span>
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    {failoverBanner.options.map((opt) => (
                      <button
                        key={opt.provider}
                        type="button"
                        data-testid={`failover-btn-${opt.provider}`}
                        onClick={() => handleFailoverSwitch(opt.provider)}
                        className="px-3 py-1 rounded-sp-sm bg-sp-accent-fill hover:opacity-90 text-sp-accent-ink font-medium text-xs transition-colors shadow-xs cursor-pointer"
                      >
                        {opt.label}
                      </button>
                    ))}
                    <button
                      type="button"
                      onClick={() => setFailoverBanner(null)}
                      className="p-1 rounded text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer"
                      title="关闭提示"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>
              )}

              <ManualWorkbench
              isVisible={route === "workbench"}
              panelTogglesInTitlebar={true}
              onPanelTogglesChange={setManualPanelToggles}
              hideMultiProviderSelector
              forceExpandSearchSignal={tourExpandSearchSignal}
              scientificMode={scientificMode}
              onScientificModeChange={(nextMode) => {
                if (nextMode !== scientificMode) {
                  geePreviewGenerationRef.current += 1;
                  sourceSwitchGenerationRef.current += 1;
                  geodataResultVersionRef.current += 1;
                  unifiedMapLayerStore.clearUnpinnedLayers("manual");
                }
                if (nextMode === "dem") {
                  if (!activeResourceIdRef.current.startsWith("dem.")) {
                    lastImageResourceIdRef.current = activeResourceIdRef.current;
                  }
                  const demResId = DEM_CODE_TO_RESOURCE_ID[demSource] || "dem.cop30.v1";
                  if (activeResourceIdRef.current !== demResId) {
                    beginResultTransition();
                    setSourceViewLoading(false);
                  }
                  activeResourceIdRef.current = demResId;
                  setActiveResourceId(demResId);
                  setScientificMode("dem");
                  return;
                }
                if (nextMode === "sar" && activeResourceIdRef.current.startsWith("dem.")) {
                  const restored = lastImageResourceIdRef.current || "science.sentinel-1.standard.v1";
                  setScientificMode("sar");
                  void handleSelectSource(restored).catch(() => {});
                  return;
                }
                setScientificMode(nextMode);
              }}
              onResetParams={handleResetParams}
              availableSources={availableSources}
              activeResourceId={activeResourceId}
              onSelectSource={(resourceId) => {
                void handleSelectSource(resourceId).catch(() => {});
              }}
              platforms={platforms}
              onPlatformsChange={setPlatforms}
              productType={productType}
              onProductTypeChange={setProductType}
              polarizations={polarizations}
              onPolarizationsChange={setPolarizations}
              beamModes={beamModes}
              onBeamModesChange={setBeamModes}
              lookDirection={lookDirection}
              onLookDirectionChange={setLookDirection}
              opticalDraft={opticalDrafts[activeResourceId]}
              onOpticalDraftChange={handleOpticalDraftChange}
              workingAoi={workingAoi}
              workingGeometry={workingGeometry}
              aoiLabel={aoiLabel}
              onReplaceAoi={(geojson, displayName, bboxTuple) => {
                adminModalCallerRef.current = "workbench";
                return handleSelectAdminBoundary(geojson, displayName, bboxTuple, { fromInline: true });
              }}
              onImportVectorSuccess={(geometry, bbox, label) => {
                aoiSelectionVersionRef.current += 1;
                setWorkingGeometry(geometry);
                setWorkingAoiState(bbox);
                setAoiLabel(label);
                setAoiErrorResetRevision((revision) => revision + 1);
              }}
              aoiErrorResetRevision={aoiErrorResetRevision}
              startDate={startDate}
              endDate={endDate}
              onStartDateChange={setStartDate}
              onEndDateChange={setEndDate}
              orbitDirection={orbitDirection}
              onOrbitDirectionChange={setOrbitDirection}
              relativeOrbit={relativeOrbit}
              onRelativeOrbitChange={setRelativeOrbit}
              path={path}
              onPathChange={setPath}
              frame={frame}
              onFrameChange={setFrame}
              searching={searching}
              searchError={searchError}
              searchErrorCode={searchErrorCode}
              onTriggerSearch={() => void handleTriggerSearch({ bypassCache: true })}
              onRefreshSearch={() => void handleTriggerSearch({ bypassCache: true })}
              activeSourceView={activeSourceView}
              nonBatchScenesActive={nonBatchScenesActive}
              frozenSearchRequest={activeSourceView?.batch_id ? batchSearchRequests.get(activeSourceView.batch_id) ?? null : null}
              demSource={demSource}
              onDemSourceChange={(nextDem) => {
                if (nextDem !== demSource) {
                  sourceSwitchGenerationRef.current += 1;
                  geodataResultVersionRef.current += 1;
                }
                setDemSource(nextDem);
                if (scientificMode === "dem") {
                  const mappedResId = DEM_CODE_TO_RESOURCE_ID[nextDem];
                  if (mappedResId && activeResourceIdRef.current !== mappedResId) {
                    beginResultTransition();
                    setSourceViewLoading(false);
                    activeResourceIdRef.current = mappedResId;
                    setActiveResourceId(mappedResId);
                  }
                }
              }}
              autoConvertEllipsoid={autoConvertEllipsoid}
              onToggleAutoConvertEllipsoid={() => setAutoConvertEllipsoid(!autoConvertEllipsoid)}
              exportSarscape={exportSarscape}
              onToggleExportSarscape={() => setExportSarscape(!exportSarscape)}
              orbitSourceType={orbitSourceType}
              onOrbitSourceTypeChange={setOrbitSourceType}
              localSlcPath={localSlcPath}
              onChangeLocalSlcPath={setLocalSlcPath}
              onPickLocalSlcPath={handlePickLocalSlc}
              localDemPath={localDemPath}
              onChangeLocalDemPath={setLocalDemPath}
              onPickLocalDemPath={handlePickLocalDem}
              inlineToolResult={inlineToolResult}
              onDismissToolResult={() => setInlineToolResult(null)}
              searchProgress={searchProgress?.resource_id === activeResourceId ? searchProgress : null}
              scenes={displayedWorkbenchScenes}
              checkedScenes={checkedScenes}
              sourceViewLoading={sourceViewLoading}
              sourceViewError={sourceViewError}
              onRetrySourceView={() => void handleSelectSource(activeResourceId).catch(() => {})}
              resultTotalCount={displayedWorkbenchTotalCount}
              loadingMore={loadingMore}
              loadMoreError={loadMoreError}
              onLoadMore={handleLoadMore}
              onLoadAll={handleLoadAll}
              batchDelivery={activeDelivery}
              pageWaiting={pageWaitingAt !== null}
              onCancelSearch={handleCancelSearch}
              cancellingSearch={cancellingSearch}
              rowStates={rowStates}
              tasksById={c1TasksById}
              taskOutcomeNotice={taskOutcomeNotice}
              onDismissTaskOutcomeNotice={() => setTaskOutcomeNotice(null)}
              selectedSceneId={selectedSceneId}
              onSelectScene={handleSelectManualScene}
              checkedSceneIds={checkedSceneIds}
              onClearChecked={() => {
                checkedScenesRef.current.clear();
                setCheckedSceneIds(new Set());
                if (displayedBatchRef.current) {
                  setResultBatchCheckedIds(workbenchBatchViewKey(displayedBatchRef.current), []);
                }
                setAllMatchingSelected(false);
                setExcludedSceneIds(new Set());
                syncWaybackPeriodsFromChecked(new Set(), scenesRef.current);
              }}
              onClearResults={handleClearResults}
              onToggleCheckScene={handleToggleCheckScene}
              onToggleCheckAll={handleToggleCheckAll}
              allMatchingSelected={allMatchingSelected}
              excludedSceneIds={excludedSceneIds}
              onToggleSelectCurrentPage={handleToggleSelectCurrentPage}
              onToggleSelectAllMatching={handleToggleSelectAllMatching}
              onRowAction={handleRowAction}
              onDownloadChecked={handleDownloadChecked}
              downloadBusy={downloadBusy}
              creatingItemIds={creatingItemIds}
              batchCreating={batchCreating}
              onOpenNisarSubsetWorkspace={() => void handleOpenNisarSubsetWorkspace()}
              nisarSubsetBusy={nisarSubsetOpenBusy}
              nisarSubsetDisabledReason={
                isNisarLogicalResourceId(activeResourceId) &&
                resolveNisarProductLevel(productType || getWorkbenchToolOptions().nisarProductLevel) === "SME2"
                  ? "NISAR SME2 属于 L3 土壤湿度粗分辨率网格产品，请直接点击「加入下载队列」获取完整文件。"
                  : null
              }
              onSyncGeeResults={handleSyncGeeResults}
              onSyncWaybackResults={handleSyncWaybackResults}
              onPreviewGeeScene={(scene) => void handlePreviewGeeScene(scene)}
              onPreviewWaybackScene={handlePreviewWaybackScene}
              waybackPreviewActive={waybackPreviewActive}
              onWaybackPreviewActiveChange={setWaybackPreviewActive}
              gacosBatchStatuses={gacosBatchStatuses}
              selectedGacosBatchIndices={selectedGacosBatchIndices}
              onToggleGacosBatchIndex={(batchIdx) => {
                const validDates = parseGacosManualDatesList(getWorkbenchToolOptions().gacosDatesText || "").validDates;
                const total = Math.max(1, splitGacosDatesIntoBatches(validDates, 20).length);
                setSelectedGacosBatchIndices((prev) => {
                  const base = prev ? new Set(prev) : new Set(Array.from({ length: total }, (_, i) => i));
                  if (base.has(batchIdx)) base.delete(batchIdx);
                  else base.add(batchIdx);
                  return Array.from(base).sort((a, b) => a - b);
                });
              }}
              onSelectAllGacosBatches={(total) => {
                setSelectedGacosBatchIndices(Array.from({ length: total }, (_, i) => i));
              }}
              onRetryGacosBatch={(batchIdx, batchDates) => {
                if (!workingGeometry || !workingAoi) return;
                const toolOpts = getWorkbenchToolOptions();
                const targetGacosDir =
                  nonTemporaryOutputDir(toolOpts.openGeodataOutputDir) ||
                  nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                  nonTemporaryOutputDir(storageRootPath) ||
                  ".";
                setGacosSubmitting(true);
                void executeStandaloneGacosRequest({
                  outputRoot: targetGacosDir,
                  manualDatesText: batchDates.join("\n"),
                  utcHour: Number.parseInt(toolOpts.gacosUtcHour || "10", 10),
                  utcMinute: Number.parseInt(toolOpts.gacosUtcMinute || "0", 10),
                  outputFormat: toolOpts.gacosOutputFormat || "geotiff",
                  studyAreaName: aoiLabel,
                  studyAreaGeometry: workingGeometry,
                  studyAreaBbox: workingAoi,
                  onBatchStatusChange: (_subIdx, state) => {
                    setGacosBatchStatuses((prev) => {
                      const next = new Map(prev);
                      next.set(batchIdx, state);
                      return next;
                    });
                  },
                })
                  .then((outcome) => {
                    if (outcome.ok) {
                      void taskOverviewSource.refreshNow().catch(() => {});
                    }
                  })
                  .finally(() => setGacosSubmitting(false));
              }}
              gacosSubmitting={gacosSubmitting}
              gacosSentinel1ImportInfo={gacosSentinel1ImportInfo}
              onImportGacosFromSentinel1={handleImportGacosFromSentinel1}
              onJumpToGacos={() => {
                const currentBatch = batchFor(activeResourceId);
                const currentBatchId =
                  currentBatch && displayedBatchRef.current === currentBatch.batch_id
                    ? currentBatch.batch_id
                    : null;
                const currentBatchRevision = currentBatchId ? currentBatch!.revision : null;
                void runGacosImportFromParams({
                  scenes: scenesRef.current,
                  checkedScenesMap: new Map(checkedScenesRef.current),
                  checkedSceneIds: new Set(checkedSceneIds),
                  allMatchingSelected,
                  excludedSceneIds: new Set(excludedSceneIds),
                  batchId: currentBatchId,
                  batchRevision: currentBatchRevision,
                  totalCount: effectiveBatchTotalCount,
                  loadedCount: scenesRef.current.length,
                });
                void handleSelectSource("atmospheric.gacos.ztd.v1");
              }}
              canBatchOpticalAoiClip
              opticalAoiClipDisabledReason={opticalAoiClipDisabledReason}
              onOpenBatchOpticalAoiClip={handleOpenBatchOpticalAoiClip}
              onOpenHyp3Processing={handleOpenInsarFromWorkbench}
              canRowOpticalAoiClip={canRowOpticalAoiClip}
              onOpenRowOpticalAoiClip={handleOpenRowOpticalAoiClip}
              drawMode={drawMode}
              drawActive={drawActive}
              onDrawModeChange={setDrawMode}
              onDrawActiveChange={setDrawActive}
              onClearLayers={handleClearAoi}
              onRectDraw={(bbox) => void handleAoiChange(bbox)}
              onPolygonDraw={handlePolygonDraw}
              onPointDraw={(lat, lng) => void handlePointDraw(lat, lng)}
              mapLayerKey={mapLayerKey}
              onLayerChange={setMapLayerKey}
              mapGlobeMode={mapGlobeMode}
              onMapGlobeModeChange={setMapGlobeMode}
              mapTerrainEnabled={mapTerrainEnabled}
              onMapTerrainEnabledChange={setMapTerrainEnabled}
              mapPlaceLabelMode={mapPlaceLabelMode}
              onMapPlaceLabelModeChange={setMapPlaceLabelMode}
              mapWorldBoundaryEnabled={mapWorldBoundaryEnabled}
              onMapWorldBoundaryEnabledChange={setMapWorldBoundaryEnabled}
              tiandituToken={tiandituToken}
              onOpenTileDownloadWorkbench={handleOpenTileDownloadWorkbench}
              syncedAgentLayers={syncedAgentLayers}
              multiSourceBatches={workbenchMultiBatches}
              activeMultiSourceBatchId={activeWorkbenchMultiBatchId}
              onSelectMultiSourceBatch={handleSelectWorkbenchMultiBatch}
              onToggleMultiSourceBatchVisibility={handleToggleWorkbenchMultiBatchVisibility}
              onRemoveMultiSourceBatch={handleRemoveWorkbenchMultiBatch}
              focusBoundsRequest={
                insarMapFocusRequest &&
                (!manualFocusBoundsRequest ||
                  insarMapFocusRequest.nonce >= manualFocusBoundsRequest.nonce)
                  ? insarMapFocusRequest
                  : manualFocusBoundsRequest
              }
              mapWorkspaceId="manual"
              onClearGeodataOverlay={() => setGeodataRasterOverlay(null)}
              onToggleSyncedAgentLayer={handleToggleSyncedAgentLayer}
              onRemoveSyncedAgentLayer={handleRemoveSyncedAgentLayer}
              onSendToAgent={handleSendManualWorkbenchToAgent}
              geodataRasterOverlay={waybackPreviewOverlay ?? geodataRasterOverlay}
              xyzTileCoverageBbox={xyzTileCoverageBbox}
              onPreviewWaybackOverlay={setWaybackPreviewOverlay}
              insarMapStageNonce={insarMapStageNonce}
              insarMapBinding={insarMapBinding}
              cfGridInspectActive={Boolean(
                cfGridInspection.activeTarget &&
                  (cfGridInspection.pickingTransectEndpoint !== null ||
                    (cfGridInspection.inspectActive && cfGridInspection.activeLayerVisible)),
              )}
              cfGridPickingTransect={cfGridInspection.pickingTransectEndpoint !== null}
              onCfGridMapClick={(lat, lon) => {
                void cfGridInspection.handleMapClick(lat, lon);
              }}
              cfGridTransectGeoJson={cfGridInspection.transectGeoJson}
              layerManagerExtraHeaderActions={
                <button
                  type="button"
                  data-testid="map-cf-grid-toggle-btn"
                  aria-pressed={cfGridPanelOpen}
                  title={translate("panels.cfGrid.triggerTitle")}
                  aria-label={translate("panels.cfGrid.triggerTitle")}
                  onClick={() => setCfGridPanelOpen((prev) => !prev)}
                  className={cn(
                    "inline-flex h-6 shrink-0 items-center gap-1 whitespace-nowrap rounded-sp-sm border px-1.5 text-xs transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    cfGridPanelOpen
                      ? "border-sp-accent bg-sp-accent/15 text-sp-accent font-medium"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <Box className="h-3 w-3 shrink-0" />
                  <span>{translate("panels.cfGrid.triggerButton")}</span>
                </button>
              }
              extraMapOverlays={
                cfGridPanelOpen ? (
                  <div
                    data-testid="cf-grid-safe-bounds"
                    className="pointer-events-none absolute inset-x-0 bottom-0 z-[795]"
                    style={{ top: "var(--eo-map-overlay-safe-top, 0px)" }}
                  >
                    <InsarCfGridMountPanel
                      workspaceDir={cfGridWorkspaceDir}
                      mapWorkspaceId="manual"
                      ownerContext="map"
                      floating={true}
                      insets={{ top: 12, right: 12, bottom: 12, left: 12 }}
                      onFocusBounds={handleCfGridFocusBounds}
                      activeTarget={cfGridInspection.activeTarget}
                      getSelectionIntentRev={cfGridInspection.getSelectionIntentRev}
                      onSelectInspectSource={handleSelectCfGridInspectSource}
                      onClearInspectSourceIfMatches={cfGridInspection.clearTargetIfMatches}
                      onOpenDrawer={cfGridInspection.openDrawer}
                      onClose={() => setCfGridPanelOpen(false)}
                      className="pointer-events-auto"
                    />
                  </div>
                ) : null
              }
              mapBottomDock={
                cfDrawerVisible &&
                cfGridInspection.activeTarget &&
                cfGridInspection.activeSource ? (
                  <div data-testid="cf-grid-drawer-dock" className="w-full">
                    {cfGridInspection.pointLoading && (
                      <div
                        data-testid="cf-grid-point-loading"
                        className="border-b border-sp-line bg-sp-surface px-3 py-1 text-xs text-sp-text-secondary"
                      >
                        {translate("panels.cfGrid.queryLoading")}
                      </div>
                    )}
                    {cfGridInspection.pointError && (
                      <div
                        role="alert"
                        data-testid="cf-grid-point-error"
                        className="border-b border-sp-danger-strong/40 bg-sp-danger-bg px-3 py-1 text-xs text-sp-danger-text"
                      >
                        {translate("panels.cfGrid.queryErrorPrefix", {
                          message: cfGridInspection.pointError,
                        })}
                      </div>
                    )}
                    <InsarTimeSeriesDrawer
                      docked
                      compact
                      workspaceDir={cfGridInspection.activeTarget.workspaceDir}
                      source={cfGridInspection.activeSource}
                      pixelData={cfGridInspection.pixelData}
                      referencePixel={cfGridInspection.referencePixel}
                      onSetReferencePixel={cfGridInspection.handleSetReferencePixel}
                      onResetReferencePixel={cfGridInspection.handleResetReferencePixel}
                      fitModel={cfGridInspection.fitModel}
                      onChangeFitModel={cfGridInspection.handleChangeFitModel}
                      stepDate={cfGridInspection.stepDate}
                      appliedStepDate={cfGridInspection.appliedStepDate}
                      onChangeStepDate={cfGridInspection.handleChangeStepDate}
                      pinnedPoints={cfGridInspection.pinnedPoints}
                      onChangePinnedPoints={cfGridInspection.setPinnedPoints}
                      transectStart={cfGridInspection.transectStart}
                      transectEnd={cfGridInspection.transectEnd}
                      onChangeTransectStart={cfGridInspection.setTransectStart}
                      onChangeTransectEnd={cfGridInspection.setTransectEnd}
                      pickingTransectEndpoint={cfGridInspection.pickingTransectEndpoint}
                      onRequestPickTransectEndpoint={cfGridInspection.setPickingTransectEndpoint}
                      onClose={cfGridInspection.closeInspection}
                    />
                  </div>
                ) : null
              }
              localPmTiles={activeLocalPmTiles}
              onLocalPmTilesChange={applyActiveLocalPmTiles}
              inlineLoginError={inlineLoginError}
              onCloseInlineLogin={() => {
                try {
                  window.sessionStorage?.removeItem("eostage:companion-credential-notice");
                } catch {
                  // ignore storage errors
                }
                setInlineLoginError(null);
                setPendingRetryAction(null);
              }}
              onSuccessInlineLogin={async () => {
                try {
                  window.sessionStorage?.removeItem("eostage:companion-credential-notice");
                } catch {
                  // ignore storage errors
                }
                const retry = pendingRetryAction;
                setPendingRetryAction(null);
                setInlineLoginError(null);
                const current = batchFor(activeResourceIdRef.current);
                if (retry && retry.generation === sourceSwitchGenerationRef.current
                  && displayedBatchRef.current === retry.batchId
                  && current?.batch_id === retry.batchId && current.revision === retry.revision) {
                  const { generation: _generation, ...retryRequest } = retry;
                  await executeDownloadTask(retryRequest);
                }
              }}
              onOpenNetworkProxySettings={() => {
                setSettingsCategory("network_proxy");
                navigate("settings");
              }}
              onOpenSettings={(accountId) => {
                const fromCompanion = Boolean(
                  (inlineLoginError as (TypedError & { companion_setup?: boolean }) | null)
                    ?.companion_setup
                );
                try {
                  if (fromCompanion) {
                    window.sessionStorage?.setItem("eostage:companion-credential-notice", "1");
                  } else {
                    window.sessionStorage?.removeItem("eostage:companion-credential-notice");
                  }
                } catch {
                  // ignore storage errors
                }
                if (accountId) {
                  dispatchPendingAccountCardFocus(accountId);
                }
                setInlineLoginError(null);
                setPendingRetryAction(null);
                setSettingsCategory("auth");
                navigate("settings");
              }}
              onOpenCatalog={(opts) => handleOpenDataCatalog(opts)}
              companionState={companionState}
              onCompanionStateChange={handleCompanionStateChange}
              onTriggerStandaloneCompanion={handleTriggerStandaloneCompanion}
              standaloneCompanionBusy={standaloneCompanionBusy}
              onRequireRuntimeComponents={(missing, reason, onContinue) => {
                setRuntimeComponentPrompt({
                  open: true,
                  missingComponents: missing,
                  reason,
                  onInstalledContinue: onContinue,
                });
              }}
            />
            </div>
          )}

          {workbenchMountReady && insarVisited && (
            <div
              className={cn(
                "flex-1 min-w-0 h-full overflow-hidden",
                effectivePageRoute === "insar" && route !== "settings" ? "flex" : "hidden",
              )}
            >
              <InsarProcessingPage
                scenes={insarStagedScenes}
                active={effectivePageRoute === "insar" && route !== "settings"}
                initialViewMode="workbench"
                allMatchingSelected={insarStagedAllMatching}
                defaultJobName={insarStagedDefaultName}
                workbenchCheckedCount={checkedScenes.length}
                focusTabRequest={insarFocusTabRequest}
                onGoToWorkbench={handleGoToWorkbenchFromInsar}
                onGoToAgent={() => navigate("agent")}
                onSyncWorkbenchChecked={() => {
                  if (checkedScenes.length > 0) {
                    setInsarStagedScenes(checkedScenes);
                    setInsarStagedAllMatching(allMatchingSelected);
                  }
                }}
                onRemoveStagedScene={(sceneId) => {
                  setInsarStagedScenes((previous) => previous.filter((scene) => scene.scene_id !== sceneId));
                }}
                onClearStagedScenes={() => {
                  setInsarStagedScenes([]);
                  setInsarStagedAllMatching(false);
                }}
                onOpenAccountSettings={() => {
                  setSettingsCategory("auth");
                  navigate("settings");
                }}
                onOpenRuntimeSettings={() => {
                  setSettingsCategory("runtime_tools");
                  navigate("settings");
                }}
                onOpenModelSettings={() => {
                  setSettingsCategory("models");
                  navigate("settings");
                }}
                onOpenFullAgent={(sid) => {
                  notifySessionsChanged();
                  if (sid) {
                    handleOpenSessionFromNav(sid);
                  } else {
                    handleStartNewChat();
                  }
                }}
                onOpenGacosRequest={() => {
                  navigate("workbench");
                  void handleSelectSource("atmospheric.gacos.ztd.v1").catch(() => {});
                }}
                onPushToMap={handlePushInsarToMap}
                onPreviewExportOnMap={handlePreviewInsarExportOnMap}
                cfGridInspection={cfGridInspection}
                onNavigateToMap={handleNavigateToMapFromInsar}
                onInsarWorkspaceRootsChange={handleInsarWorkspaceRootsChange}
                preloadedWorkspaceRoots={preloadedProjectRoots}
                onSubmitted={() => void taskOverviewSource.refreshNow()}
                onDownloadCompleted={() => void taskOverviewSource.refreshNow()}
              />
            </div>
          )}

          {effectivePageRoute === "plugins" && (
            <div className={cn("flex flex-1 min-w-0 h-full overflow-hidden", route === "settings" && "hidden")}>
              <LazyChunkErrorBoundary>
                <Suspense fallback={<LazySurfaceFallback />}>
                  <PluginsAndSkillsPage
                    onNavigate={navigate}
                    onOpenRuntimeSettings={() => {
                      setSettingsCategory("runtime_tools");
                      navigate("settings");
                    }}
                  />
                </Suspense>
              </LazyChunkErrorBoundary>
            </div>
          )}

          {route === "settings" && (
            <div className="flex flex-1 min-w-0 h-full overflow-hidden">
              <SettingsModal
                variant="page"
                open={true}
                hideNav={true}
                category={settingsCategory}
                onCategoryChange={setSettingsCategory}
                onClose={handleCloseSettings}
                initialCategory={settingsCategory}
                dark={dark}
                onToggleDark={onToggleDark}
                fontSize={shellFontSize}
                onFontSizeChange={changeShellFontSize}
                cdsePanel={<DesktopCdseAccountPanel onChanged={refreshCreds} />}
                usgsPanel={<DesktopUsgsAccountPanel onChanged={refreshCreds} />}
                bhoonidhiPanel={<DesktopBhoonidhiAccountPanel onChanged={refreshCreds} />}
                earthdataPanel={<DesktopEarthdataAccountPanel onChanged={refreshCreds} />}
                storagePanel={
                  <StorageSettingsTab
                    storageRootPath={storageRootPath}
                    onChangeStoragePath={handlePickStoragePath}
                    onSaveStoragePath={handleSaveStoragePath}
                  />
                }
                tourOpenAddProviderSignal={tourOpenAddProviderSignal}
                onSyncDemConcurrency={(limit) => handleSaveDemConcurrency(limit)}
              />
            </div>
          )}

          {/* 行政区划边界定位模态对话框 */}
          <AdminBoundaryModal
            open={showAdminModal}
            onClose={() => {
              adminModalCallerRef.current = "workbench";
              setShowAdminModal(false);
            }}
            onSelectBoundary={handleSelectAdminBoundary}
          />

          <EOStageLoginModal
            open={eostageLoginOpen}
            onClose={() => setEostageLoginOpen(false)}
            onSuccess={(next) => setEostageAccount(next)}
          />

          <EOStageBillingModal
            open={eostageBillingState.open}
            initialTab={eostageBillingState.tab}
            account={eostageAccount}
            onClose={() => setEostageBillingState((prev) => ({ ...prev, open: false }))}
            onOpenOfficialModelSettings={() => {
              setSettingsCategory("models");
              navigate("settings");
            }}
          />

          {showAvailableUpdateToast && availableTitlebarUpdate && (
            <div
              role="status"
              aria-live="polite"
              aria-label={translate("shell.appUpdate.toastAria")}
              data-testid="app-update-available-toast"
              className="fixed top-14 right-4 z-[2450] flex max-w-[340px] flex-col gap-2.5 rounded-card border border-sp-line bg-sp-surface p-3.5 text-sp-text shadow-overlay"
            >
              <div className="flex items-start justify-between gap-2.5">
                <div className="min-w-0 flex-1">
                  <div className="text-[13px] font-semibold leading-snug text-sp-text truncate">
                    {translate("shell.appUpdate.foundTitle", {
                      version: formatVersionDisplay(availableTitlebarUpdate.latest_version),
                    })}
                  </div>
                  <div className="mt-0.5 text-xs leading-snug text-sp-text-muted">
                    {translate("shell.appUpdate.notificationDetail")}
                  </div>
                </div>
                <button
                  type="button"
                  data-testid="app-update-toast-dismiss-btn"
                  aria-label={translate("shell.appUpdate.toastDismissAria")}
                  onClick={() => setDismissedUpdateToastVersion(availableUpdateNormVersion)}
                  className="flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>
              <div className="flex items-center justify-end gap-2">
                <button
                  type="button"
                  data-testid="app-update-toast-skip-btn"
                  onClick={() => {
                    const targetVer = availableTitlebarUpdate.latest_version;
                    if (!targetVer) return;
                    if (
                      updateInstallBusyVersionRef.current &&
                      normalizeVersionTag(targetVer) === updateInstallBusyVersionRef.current
                    ) {
                      void cancelAppUpdateInstall(targetVer, { silent: true });
                    }
                    writeSkippedUpdateVersion(targetVer);
                    setSkippedUpdateVersion(targetVer);
                  }}
                  className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
                >
                  {translate("shell.appUpdate.toastSkipVersionBtn")}
                </button>
                <button
                  type="button"
                  data-testid="app-update-toast-view-btn"
                  onClick={() => {
                    setHasOpenedUpdateDialogForVersion(availableUpdateNormVersion);
                    if (availableTitlebarUpdate.latest_version) {
                      markUpdateNotificationRead(availableTitlebarUpdate.latest_version);
                    }
                    setUpdateDialogOpen(true);
                  }}
                  className="inline-flex h-7 items-center rounded-sp-sm bg-[#18181b] px-3 text-xs font-medium text-white transition-colors hover:bg-[#27272a] cursor-pointer whitespace-nowrap dark:bg-[#f4f4f5] dark:text-[#18181b] dark:hover:bg-[#e4e4e7]"
                >
                  {translate("shell.appUpdate.toastViewUpdateBtn")}
                </button>
              </div>
            </div>
          )}

          <AppUpdateDialog
            open={updateDialogOpen}
            update={availableTitlebarUpdate}
            downloading={Boolean(updateInstallBusyVersion)}
            downloadingVersion={updateInstallBusyVersion}
            downloadProgress={updateDownloadProgress}
            exiting={updateExitingForInstall}
            statusByVersion={updateInstallStatuses}
            onStartDownload={startAppUpdateInstall}
            onCancelDownload={(ver, opts) => cancelAppUpdateInstall(ver, opts)}
            onClose={() => setUpdateDialogOpen(false)}
            onSkipVersion={(ver) => {
              if (
                updateInstallBusyVersionRef.current &&
                normalizeVersionTag(ver) === updateInstallBusyVersionRef.current
              ) {
                void cancelAppUpdateInstall(ver, { silent: true });
              }
              writeSkippedUpdateVersion(ver);
              setSkippedUpdateVersion(ver);
            }}
          />

          {/* 全局数据清单模态对话框（支持从左侧栏「数据清单」、顶栏菜单或 Ctrl+K 直接打开） */}
          {dataCatalogOpen && (
            <LazyChunkErrorBoundary compact>
              <Suspense fallback={null}>
                <DataSourceCatalogModal
                  isOpen={dataCatalogOpen}
                  lockedToGee={dataCatalogGeeOnly}
                  closeOnHashChange={!guidedTourOpen}
                  initialCategory={dataCatalogInitialCategory}
                  initialQuery={dataCatalogInitialQuery}
                  onClose={() => {
                    setDataCatalogOpen(false);
                    setDataCatalogGeeOnly(false);
                    setDataCatalogInitialCategory(undefined);
                    setDataCatalogInitialQuery("");
                  }}
                  availableSources={availableSources}
                  activeResourceId={activeResourceId}
                  onSelectSource={(resourceId) => {
                    void handleSelectSource(resourceId).catch(() => {});
                    if (effectivePageRoute !== "workbench") {
                      navigate("workbench");
                    }
                  }}
                  workingBbox={useAgentTopbarAoi ? agentEffectiveAoi : workingAoi}
                  workingGeometry={
                    (useAgentTopbarAoi ? agentEffectiveGeometry : workingGeometry) as
                      | Record<string, unknown>
                      | null
                  }
                  mapWorkspaceId={
                    effectivePageRoute === "agent" && agentIsIsolated && activeAgentSessionId
                      ? `agent:${activeAgentSessionId}`
                      : "manual"
                  }
                  workspaceId={catalogWorkspaceId}
                  onOpenAccountSettings={() => {
                    setDataCatalogOpen(false);
                    setDataCatalogInitialCategory(undefined);
                    setDataCatalogInitialQuery("");
                    setSettingsCategory("auth");
                    navigate("settings");
                  }}
                />
              </Suspense>
            </LazyChunkErrorBoundary>
          )}

          <GlobalCommandPalette
            open={commandPaletteOpen}
            onOpenChange={setCommandPaletteOpen}
            onSearchOpenScience={(q) => {
              setDataCatalogGeeOnly(false);
              setDataCatalogInitialCategory("open-science");
              setDataCatalogInitialQuery(q);
              setDataCatalogOpen(true);
            }}
            enableGlobalShortcut
            onNavigate={(nextRoute) => navigate(nextRoute)}
            onOpenScientificMode={(mode, presetTool) => {
              navigate("workbench");
              if (mode !== scientificModeRef.current) {
                modeSwitchGenerationRef.current += 1;
                searchRunTokenRef.current += 1;
                geePreviewGenerationRef.current += 1;
                searchingRef.current = false;
                setSearching(false);
                scientificModeRef.current = mode;
              }
              if (mode === "convert") {
                if (presetTool === "sarscape" || presetTool === "ellipsoid") {
                  updateWorkbenchToolOptions({ convertOutputMode: presetTool });
                }
                setScientificMode("convert");
                return;
              }
              if (mode === "burst_safe") {
                setScientificMode("burst_safe");
                return;
              }
              if (mode === "dem") {
                if (!activeResourceIdRef.current.startsWith("dem.")) {
                  lastImageResourceIdRef.current = activeResourceIdRef.current;
                }
                const demResId = DEM_CODE_TO_RESOURCE_ID[demSource] || "dem.cop30.v1";
                if (activeResourceIdRef.current !== demResId) {
                  beginResultTransition();
                  setSourceViewLoading(false);
                }
                activeResourceIdRef.current = demResId;
                setActiveResourceId(demResId);
                setScientificMode("dem");
                return;
              }
              setScientificMode(mode);
            }}
            onOpenSettingsCategory={(cat) => {
              setSettingsCategory(cat);
              navigate("settings");
            }}
            onOpenSession={(sessionId) => {
              handleOpenSessionFromNav(sessionId);
            }}
            onNewChat={() => {
              handleStartNewChat();
            }}
            onSelectDataSource={(resourceId) => {
              void handleSelectSource(resourceId).catch(() => {});
              if (effectivePageRoute !== "workbench" && effectivePageRoute !== "agent") {
                navigate("workbench");
              }
            }}
            onSelectSkill={() => {
              navigate("plugins");
            }}
            onOpenTask={(taskId) => {
              setDrawerFocusTask((prev) => ({ taskId, nonce: (prev?.nonce ?? 0) + 1 }));
              navigate("downloads");
            }}
            onOpenLocalPath={async (targetPath) => {
              try {
                await openPath(targetPath);
              } catch {
                setTaskOutcomeNotice({
                  tone: "danger",
                  text: translate("mapWorkbench.desktop.openOutputFailed"),
                });
              }
            }}
            onOpenAoiSearch={() => {
              adminModalCallerRef.current = useAgentTopbarAoi ? "agent" : "workbench";
              setShowAdminModal(true);
            }}
            workspaces={paletteWorkspaces}
            activeWorkspaceId={activeWorkspace?.workspace_id ?? null}
            onSelectWorkspace={(wsId) => void handleSelectWorkspace(wsId)}
            onCreateWorkspace={() => void handleCreateWorkspace()}
            sessions={paletteSessions}
            tasks={c1Tasks}
            localPaths={commandPaletteLocalPaths}
          />
        </div>
      </div>

      {/* 行下载按批次确认；完整产品下载统一走精简目的目录确认框，与 AOI 裁剪弹窗彻底分离 */}
      {downloadConfirmationDraft && (
        <DownloadDestinationConfirmation
          key={(() => {
            let hash = 2166136261;
            for (const id of downloadConfirmationDraft.selectedProductIds) {
              for (let i = 0; i < id.length; i += 1) {
                hash ^= id.charCodeAt(i);
                hash = Math.imul(hash, 16777619);
              }
            }
            return `${downloadConfirmationDraft.sourceBatchId}:${downloadConfirmationDraft.sourceBatchRevision}:${downloadConfirmationDraft.selectionScope}:${downloadConfirmationDraft.selectedProductIds.length}:${hash >>> 0}`;
          })()}
          draft={downloadConfirmationDraft}
          deferCompanionsToOnConfirm={true}
          activeResourceId={downloadConfirmationDraft.frozenResourceId ?? activeResourceId}
          aoiBbox={
            downloadConfirmationDraft.frozenAoiBbox !== undefined
              ? downloadConfirmationDraft.frozenAoiBbox
              : workingAoi
          }
          aoiGeometry={
            downloadConfirmationDraft.frozenAoiGeometry !== undefined
              ? downloadConfirmationDraft.frozenAoiGeometry
              : workingGeometry
          }
          selectedScenes={
            downloadConfirmationDraft.frozenSelectedScenes
              ? (downloadConfirmationDraft.frozenSelectedScenes as SceneRow[])
              : downloadConfirmationDraft.selectedProductIds
                  .map(
                    (id) =>
                      sceneByIdOrKeyMap.get(id) ??
                      checkedScenesRef.current.get(id) ??
                      findAgentSceneBatchOwner(
                        effectivePageRoute === "agent"
                          ? peekAgentSessionWorkspaceState(activeAgentSessionIdRef.current)
                          : null,
                        id
                      )?.scene
                  )
                  .filter((s): s is SceneRow => Boolean(s))
          }
          candidateScenes={(() => {
            const byKey = new Map<string, SceneRow>();
            for (const s of scenes) {
              const key = s.product_key?.trim() || s.scene_id.trim();
              if (key && !byKey.has(key)) byKey.set(key, s);
            }
            for (const s of checkedScenesRef.current.values()) {
              const key = s.product_key?.trim() || s.scene_id.trim();
              if (key && !byKey.has(key)) byKey.set(key, s);
            }
            return Array.from(byKey.values());
          })()}
          chooseDirectory={async (currentDir) => {
            const picked = await pickDirectory(
              translate("mapWorkbench.desktop.chooseTaskOutput"),
              currentDir || readLastDownloadDir() || undefined,
            );
            if (!picked.ok) throw new Error(translate("mapWorkbench.desktop.chooseDirectoryFailed"));
            return picked.path?.trim() || null;
          }}
          defaultOutputRoot={
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath)
          }
          duplicateMatches={downloadDuplicateMatches}
          precheckResult={downloadPrecheckResult}
          precheckLoading={downloadPrecheckLoading}
          duplicatePolicy={downloadDuplicatePolicy}
          onDuplicatePolicyChange={setDownloadDuplicatePolicy}
          onOutputRootChange={setDownloadTargetOutputDir}
          onGroupByTrackSubdirChange={setDownloadGroupByTrackSubdir}
          onPrecheckFilterChange={({ selectedIds, predicate }) => {
            setDownloadPrecheckSelectedIdsOverride(selectedIds);
            setDownloadPrecheckPredicateOverride(predicate);
          }}
          onAllMatchPredicateChange={(predicate) => {
            if (!downloadConfirmationDraft || downloadConfirmationDraft.selectionScope !== "all_matching") return;
            const reqRouteRev = routeGuardRef.current.getRouteRevision();
            const previewSeq = routeGuardRef.current.nextAllMatchPreviewSeq();
            const targetBatchId = downloadConfirmationDraft.sourceBatchId;
            const targetRevision = downloadConfirmationDraft.sourceBatchRevision;
            const excludedIds = downloadConfirmationDraft.excludedProductIds
              ? [...downloadConfirmationDraft.excludedProductIds]
              : [];
            setDownloadConfirmationDraft((prev) =>
              prev && prev.sourceBatchId === targetBatchId && prev.selectionScope === "all_matching"
                ? { ...prev, allMatchPredicate: predicate, allMatchPreviewLoading: true }
                : prev,
            );
            void previewAllMatchTask({
              batch_id: targetBatchId,
              expected_revision: targetRevision,
              predicate: predicate ?? { version: 1 },
              excluded_item_ids: excludedIds,
            })
              .then((resolved) => {
                if (!routeGuardRef.current.isAllMatchPreviewCurrent(reqRouteRev, previewSeq)) return;
                setDownloadConfirmationDraft((prev) =>
                  prev && prev.sourceBatchId === targetBatchId && prev.selectionScope === "all_matching"
                    ? {
                        ...prev,
                        allMatchPreview: resolved,
                        allMatchPredicate: predicate,
                        allMatchPreviewLoading: false,
                        selectedProductCount: resolved.admissible_count,
                      }
                    : prev,
                );
              })
              .catch(() => {
                if (!routeGuardRef.current.isAllMatchPreviewCurrent(reqRouteRev, previewSeq)) return;
                setDownloadConfirmationDraft((prev) =>
                  prev && prev.sourceBatchId === targetBatchId && prev.selectionScope === "all_matching"
                    ? { ...prev, allMatchPreviewLoading: false }
                    : prev,
                );
              });
          }}
          onCancel={() => {
            routeGuardRef.current.invalidateAllPendingDrafts();
            setDownloadConfirmationDraft(null);
          }}
          onOpenAccountSettings={(accountId) => {
            if (
              downloadConfirmationDraft?.acquisition.frozenParameters?.download_orbit === true ||
              downloadConfirmationDraft?.acquisition.frozenParameters?.request_gacos === true
            ) {
              try {
                window.sessionStorage?.setItem("eostage:companion-credential-notice", "1");
              } catch {
                // ignore storage errors
              }
            }
            dispatchPendingAccountCardFocus(accountId);
            setDownloadConfirmationDraft(null);
            setSettingsCategory("auth");
            navigate("settings");
          }}
          onConfirmSarCompanions={async ({ includeDem, demConvertToWgs84Ellipsoid, demExportSarscape, outputDir }) => {
            const targetResId =
              downloadConfirmationDraft?.frozenResourceId || activeResourceIdRef.current;
            const resolvedWgs84 = demConvertToWgs84Ellipsoid ?? companionStateRef.current.demConvertToWgs84Ellipsoid ?? true;
            const resolvedSarscape = demExportSarscape ?? companionStateRef.current.demExportSarscape ?? true;
            setSavedCompanionDemPreference(targetResId, includeDem);
            setSavedCompanionDemExportOptions(targetResId, {
              convertToWgs84Ellipsoid: resolvedWgs84,
              exportSarscape: resolvedSarscape,
            });
            companionStateRef.current = {
              ...companionStateRef.current,
              dem: includeDem,
              demConvertToWgs84Ellipsoid: resolvedWgs84,
              demExportSarscape: resolvedSarscape,
            };
            setCompanionState((prev) => ({
              ...prev,
              dem: includeDem,
              demConvertToWgs84Ellipsoid: resolvedWgs84,
              demExportSarscape: resolvedSarscape,
            }));
            if (!includeDem) return;
            const allKnownScenes = downloadConfirmationDraft?.frozenSelectedScenes
              ? [...downloadConfirmationDraft.frozenSelectedScenes]
              : [
                  ...scenesRef.current,
                  ...Array.from(checkedScenesRef.current.values()),
                ];
            const demTargetAoi =
              downloadConfirmationDraft?.frozenAoiBbox !== undefined
                ? downloadConfirmationDraft.frozenAoiBbox
                : workingAoi;
            const companionExtentMode = companionStateRef.current.extentMode;
            const demBbox = resolveAuxiliaryExtent(
              companionExtentMode,
              demTargetAoi,
              allKnownScenes
            );
            if (demBbox) {
              await runCompanionCop30DemWithPrompt(
                demBbox,
                outputDir,
                () => {
                  setTaskOutcomeNotice({
                    tone: "neutral",
                    text: translate("mapWorkbench.desktop.companionDemCreated"),
                  });
                },
                {
                  convertToWgs84Ellipsoid: resolvedWgs84,
                  exportSarscape: resolvedSarscape,
                  allowExplicitBboxOverride:
                    companionExtentMode === "scene_coverage" ||
                    companionExtentMode === "redraw_on_map",
                },
              );
              void taskOverviewSource.refreshNow().catch(() => {});
            }
          }}
          onConfirm={async (confirmed, confirmedCompanions) => {
            if (
              confirmed.acquisition.frozenParameters?.dedicated_geodata === true ||
              confirmed.acquisition.frozenParameters?.asf_full_scene === true
            ) {
              const frozen = confirmed.acquisition.frozenParameters;
              const dedicatedAction = typeof frozen?.dedicated_action === "string"
                ? frozen.dedicated_action
                : "";
              const targetIds = [...confirmed.selectedProductIds];
              const cleanOut = confirmed.outputRoot.trim();
              const dedicatedOptimisticDirToken = cleanOut
                ? beginOptimisticLastDownloadDir(cleanOut)
                : null;
              if (cleanOut) {
                if (dedicatedAction === "xyz_tiles") {
                  updateWorkbenchToolOptions({ xyzTileOutputDir: cleanOut });
                } else if (dedicatedAction === "dem_download") {
                  updateWorkbenchToolOptions({ demOutputDir: cleanOut });
                } else if (dedicatedAction === "orbit_download") {
                  updateWorkbenchToolOptions({ orbitOutputDir: cleanOut });
                } else {
                  updateWorkbenchToolOptions({ openGeodataOutputDir: cleanOut });
                }
              }
              if (dedicatedAction === "xyz_tiles") {
                const reqSourceGen = sourceSwitchGenerationRef.current;
                const reqModeGen = modeSwitchGenerationRef.current;
                const multiXyzSnaps =
                  Array.isArray(frozen?.frozen_xyz_snapshots) &&
                  frozen.frozen_xyz_snapshots.length > 1
                    ? (frozen.frozen_xyz_snapshots as FrozenXyzSnapshot[])
                    : null;
                const singleXyzSnap = (frozen?.frozen_xyz_snapshot ?? undefined) as
                  | FrozenXyzSnapshot
                  | undefined;
                const xyzAutoConvert =
                  typeof frozen?.auto_convert_ellipsoid === "boolean"
                    ? frozen.auto_convert_ellipsoid
                    : undefined;
                const xyzResourceId =
                  singleXyzSnap?.resourceId ||
                  multiXyzSnaps?.[0]?.resourceId ||
                  activeResourceIdRef.current;
                const plannerSnaps = multiXyzSnaps ?? (singleXyzSnap ? [singleXyzSnap] : []);
                const asyncPlan = planXyzTileAsyncSubmission(plannerSnaps, cleanOut);
                let submitXyzTaskFn:
                  | ((
                      spec: import("@/lib/xyzTileProgressStore").XyzTileTaskSpec,
                    ) => Promise<import("@/lib/xyzTileProgressStore").SubmitXyzTileTaskResponse>)
                  | undefined;
                try {
                  submitXyzTaskFn = getDesktopShellBridge().application.xyzTilesSubmitTask;
                } catch {
                  submitXyzTaskFn = undefined;
                }
                if (asyncPlan.mode === "async" && typeof submitXyzTaskFn === "function") {
                  const submitFn = submitXyzTaskFn;
                  const runAsyncXyzSubmit = async (
                    specsToSubmit: readonly import("@/lib/xyzTileProgressStore").XyzTileTaskSpec[],
                    dirToken: ReturnType<typeof beginOptimisticLastDownloadDir> | null,
                    hadPriorSuccess: boolean = false,
                  ) => {
                    let remainingSpecs = [...specsToSubmit];
                    let anyCreated = hadPriorSuccess;
                    let createdInAttempt = 0;
                    setDownloadBusy(true);
                    try {
                      while (remainingSpecs.length > 0) {
                        const spec = remainingSpecs[0]!;
                        const resp = await submitFn(spec);
                        remainingSpecs = remainingSpecs.slice(1);
                        createdInAttempt += 1;
                        anyCreated = true;
                        seedXyzTileProgress(resp.progress);
                      }
                      rememberLastDownloadDir(cleanOut);
                      void taskOverviewSource.refreshNow().catch(() => {});
                    } catch (cause) {
                      if (anyCreated) {
                        rememberLastDownloadDir(cleanOut);
                        void taskOverviewSource.refreshNow().catch(() => {});
                      } else if (dirToken) {
                        rollbackLastDownloadDirIfEpoch(dirToken.epoch, dirToken.previousDir);
                      }
                      const message =
                        cause instanceof Error && cause.message.trim()
                          ? cause.message
                          : formatBridgeErrorValue(cause);
                      const accountAction = resolveAccountActionFromError(cause, xyzResourceId);
                      const errPrepId = `prep-xyz-err-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
                      const pendingTail = [...remainingSpecs];
                      const failedPrep: DesktopPendingDownloadPreparation = {
                        id: errPrepId,
                        title: humanPreparationTitle(xyzResourceId),
                        count: pendingTail.length > 0 ? pendingTail.length : specsToSubmit.length,
                        outputRoot: cleanOut,
                        status: "failed",
                        createdAtMs: Date.now(),
                        baselineTaskIds: snapshotBaselineTaskIds(),
                        resourceId: xyzResourceId,
                        error: message,
                        actionAccountId: accountAction.actionAccountId,
                        actionLabel: accountAction.actionLabel,
                        onRetry: () => {
                          setPendingDownloadPreparations((prev) =>
                            prev.filter((item) => item.id !== errPrepId),
                          );
                          const retryToken =
                            !anyCreated && cleanOut
                              ? beginOptimisticLastDownloadDir(cleanOut)
                              : null;
                          void runAsyncXyzSubmit(
                            pendingTail.length > 0 ? pendingTail : specsToSubmit,
                            retryToken,
                            anyCreated || createdInAttempt > 0,
                          );
                        },
                      };
                      setPendingDownloadPreparations((prev) => [failedPrep, ...prev]);
                      setTaskOutcomeNotice({ tone: "danger", text: message });
                    } finally {
                      setDownloadBusy(false);
                    }
                  };
                  let needsNativeGis = false;
                  let needsGcj02Rectify = false;
                  for (const spec of asyncPlan.specs) {
                    const rectifyGcj02 = Boolean(spec.rectify_gcj02);
                    const isGcj02Spec =
                      rectifyGcj02 ||
                      isGcj02PlannerSource(spec.source_key, spec.custom_url_template || "");
                    if (
                      requiresNativeGisRuntime({
                        format: spec.export_format,
                        outputCrs: spec.output_crs,
                        isGcj02Source: isGcj02Spec,
                        rectifyGcj02,
                      })
                    ) {
                      needsNativeGis = true;
                      if (isGcj02Spec && rectifyGcj02) {
                        needsGcj02Rectify = true;
                      }
                    }
                  }
                  if (needsNativeGis) {
                    const ready = await ensureRuntimeComponentsReady(
                      ["native-gis-runtime"],
                      needsGcj02Rectify ? "xyz_gcj02_rectify" : "xyz_tile_stitch",
                      {
                        onInstalledContinue: () => {
                          setDownloadConfirmationDraft(null);
                          setDownloadDrawerOpen(true);
                          const resumeDirToken = cleanOut
                            ? beginOptimisticLastDownloadDir(cleanOut)
                            : null;
                          return runAsyncXyzSubmit(asyncPlan.specs, resumeDirToken, false);
                        },
                      },
                    );
                    if (!ready) {
                      if (dedicatedOptimisticDirToken) {
                        rollbackLastDownloadDirIfEpoch(
                          dedicatedOptimisticDirToken.epoch,
                          dedicatedOptimisticDirToken.previousDir,
                        );
                      }
                      return;
                    }
                  }
                  setDownloadConfirmationDraft(null);
                  setDownloadDrawerOpen(true);
                  void runAsyncXyzSubmit(asyncPlan.specs, dedicatedOptimisticDirToken, false);
                  return;
                }
                const prepId = `prep-xyz-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
                const xyzCount = multiXyzSnaps?.length || targetIds.length || 1;
                let xyzAttemptCount = 0;
                const runXyzPreparation = async () => {
                  const attemptDirToken =
                    xyzAttemptCount++ === 0
                      ? dedicatedOptimisticDirToken
                      : cleanOut
                        ? beginOptimisticLastDownloadDir(cleanOut)
                        : null;
                  let prepSettledAsFailed = false;
                  const xyzBaselineTaskIds = snapshotBaselineTaskIds();
                  const xyzPreparation: DesktopPendingDownloadPreparation = {
                    id: prepId,
                    title: humanPreparationTitle(xyzResourceId),
                    count: xyzCount,
                    outputRoot: cleanOut,
                    status: "preparing",
                    createdAtMs: Date.now(),
                    baselineTaskIds: xyzBaselineTaskIds,
                    resourceId: xyzResourceId,
                    error: undefined,
                    onRetry: () => runXyzPreparation(),
                  };
                  setPendingDownloadPreparations((prev) =>
                    prev.some((item) => item.id === prepId)
                      ? prev.map((item) => (item.id === prepId ? xyzPreparation : item))
                      : [xyzPreparation, ...prev],
                  );
                  lastTriggerErrorRef.current = null;
                  lastXyzProducedOutputRef.current = false;
                  setDownloadBusy(true);
                  let anySucceeded = false;
                  let anyProducedOutput = false;
                  try {
                    if (multiXyzSnaps) {
                      for (const snap of multiXyzSnaps) {
                        if (
                          !isMountedRef.current ||
                          sourceSwitchGenerationRef.current !== reqSourceGen ||
                          modeSwitchGenerationRef.current !== reqModeGen ||
                          activeResourceIdRef.current !== snap.resourceId
                        ) {
                          break;
                        }
                        lastXyzProducedOutputRef.current = false;
                        const ok = Boolean(await handleTriggerSearch({
                          forceDownload: true,
                          overrideOutputDir: cleanOut,
                          explicitWaybackPeriods:
                            snap.waybackPeriods.length > 0 ? snap.waybackPeriods : undefined,
                          frozenXyzSnapshot: snap,
                        }));
                        anySucceeded = anySucceeded || ok;
                        anyProducedOutput = anyProducedOutput || lastXyzProducedOutputRef.current;
                      }
                    } else {
                      anySucceeded = Boolean(await handleTriggerSearch({
                        forceDownload: true,
                        overrideOutputDir: cleanOut,
                        overrideAutoConvertEllipsoid: xyzAutoConvert,
                        frozenXyzSnapshot: singleXyzSnap,
                      }));
                      anyProducedOutput = lastXyzProducedOutputRef.current;
                    }
                    if (!isMountedRef.current) {
                      if (!anySucceeded && !anyProducedOutput && attemptDirToken) {
                        rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                      }
                      return;
                    }
                    if (
                      sourceSwitchGenerationRef.current !== reqSourceGen ||
                      modeSwitchGenerationRef.current !== reqModeGen
                    ) {
                      if (!anySucceeded && !anyProducedOutput && attemptDirToken) {
                        rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                      }
                      setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== prepId));
                      return;
                    }
                    if (!anySucceeded && !anyProducedOutput) {
                      if (attemptDirToken) {
                        rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                      }
                      const errMsg =
                        lastTriggerErrorRef.current || translate("mapWorkbench.desktop.actionFailed");
                      const accountAction = resolveAccountActionFromError(errMsg, xyzResourceId);
                      prepSettledAsFailed = true;
                      setPendingDownloadPreparations((prev) =>
                        upsertFailedPendingPreparation(prev, xyzPreparation, {
                          error: errMsg,
                          actionAccountId: accountAction.actionAccountId,
                          actionLabel: accountAction.actionLabel,
                        }),
                      );
                      setTaskOutcomeNotice({ tone: "danger", text: errMsg });
                      return;
                    }
                    rememberLastDownloadDir(cleanOut);
                    setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== prepId));
                    void taskOverviewSource.refreshNow().catch(() => {});
                  } catch (cause) {
                    if (!anySucceeded && !anyProducedOutput && attemptDirToken) {
                      rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                    }
                    const message = cause instanceof Error && cause.message.trim()
                      ? cause.message
                      : formatBridgeErrorValue(cause);
                    const accountAction = resolveAccountActionFromError(cause, xyzResourceId);
                    prepSettledAsFailed = true;
                    setPendingDownloadPreparations((prev) =>
                      upsertFailedPendingPreparation(prev, xyzPreparation, {
                        error: message,
                        actionAccountId: accountAction.actionAccountId,
                        actionLabel: accountAction.actionLabel,
                      }),
                    );
                    setTaskOutcomeNotice({ tone: "danger", text: message });
                  } finally {
                    if (!prepSettledAsFailed) {
                      setPendingDownloadPreparations((prev) =>
                        prev.filter((item) => !(item.id === prepId && item.status === "preparing")),
                      );
                    }
                    setDownloadBusy(false);
                  }
                };
                // Immediately hand off to Download Center and close modal before any await.
                setDownloadConfirmationDraft(null);
                setDownloadDrawerOpen(true);
                void runXyzPreparation();
                return;
              }
              setDownloadConfirmationDraft(null);
              if (
                dedicatedAction === "dem_download" ||
                dedicatedAction === "orbit_download"
              ) {
                const prepId = `prep-${dedicatedAction}-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
                const dedicatedResourceId =
                  dedicatedAction === "dem_download"
                    ? ((frozen?.frozen_dem_snapshot as FrozenDemSnapshot | undefined)?.resourceId || activeResourceIdRef.current)
                    : ((frozen?.frozen_orbit_snapshot as FrozenOrbitSnapshot | undefined)?.resourceId || activeResourceIdRef.current);
                const dedicatedBaselineTaskIds = snapshotBaselineTaskIds();
                const dedicatedPreparation: DesktopPendingDownloadPreparation = {
                  id: prepId,
                  title: humanPreparationTitle(dedicatedResourceId),
                  count: targetIds.length || 1,
                  outputRoot: cleanOut,
                  status: "preparing",
                  createdAtMs: Date.now(),
                  baselineTaskIds: dedicatedBaselineTaskIds,
                  resourceId: dedicatedResourceId,
                  error: undefined,
                };
                setPendingDownloadPreparations((prev) => [dedicatedPreparation, ...prev]);
                setDownloadDrawerOpen(true);
                setDownloadBusy(true);
                let dedicatedOk = false;
                try {
                  dedicatedOk = Boolean(await handleTriggerSearch({
                    forceDownload: true,
                    overrideOutputDir: cleanOut,
                    prepId,
                    overrideAutoConvertEllipsoid:
                      typeof frozen?.auto_convert_ellipsoid === "boolean"
                        ? frozen.auto_convert_ellipsoid
                        : undefined,
                    overrideExportSarscape:
                      typeof frozen?.export_sarscape === "boolean"
                        ? frozen.export_sarscape
                        : undefined,
                    frozenDemSnapshot:
                      dedicatedAction === "dem_download"
                        ? ((frozen?.frozen_dem_snapshot ?? undefined) as FrozenDemSnapshot | undefined)
                        : undefined,
                    frozenOrbitSnapshot:
                      dedicatedAction === "orbit_download"
                        ? ((frozen?.frozen_orbit_snapshot ?? undefined) as FrozenOrbitSnapshot | undefined)
                        : undefined,
                  }));
                  if (dedicatedOk) {
                    rememberLastDownloadDir(cleanOut);
                  } else if (dedicatedOptimisticDirToken) {
                    rollbackLastDownloadDirIfEpoch(
                      dedicatedOptimisticDirToken.epoch,
                      dedicatedOptimisticDirToken.previousDir,
                    );
                  }
                  void taskOverviewSource.refreshNow().catch(() => {});
                } catch (err) {
                  if (dedicatedOptimisticDirToken) {
                    rollbackLastDownloadDirIfEpoch(
                      dedicatedOptimisticDirToken.epoch,
                      dedicatedOptimisticDirToken.previousDir,
                    );
                  }
                  throw err;
                } finally {
                  setPendingDownloadPreparations((prev) =>
                    prev.filter((item) => {
                      if (item.id !== prepId || item.status !== "preparing") return true;
                      const stamped = typeof item.createdTaskId === "string" && item.createdTaskId.trim().length > 0;
                      return dedicatedOk && stamped;
                    }),
                  );
                  setDownloadBusy(false);
                }
                return;
              }
              if (frozen?.asf_full_scene === true) {
                const targetIdSet = new Set(targetIds);
                const selectedScenes = (downloadConfirmationDraft?.frozenSelectedScenes ?? []).filter(
                  (scene) => targetIdSet.has(scene.scene_id) || (scene.product_key ? targetIdSet.has(scene.product_key) : false),
                );
                const items = selectedScenes
                  .map(asfFullSceneTaskItemFromScene)
                  .filter((item): item is NonNullable<typeof item> => Boolean(item));
                if (items.length !== targetIds.length) {
                  if (dedicatedOptimisticDirToken) {
                    rollbackLastDownloadDirIfEpoch(
                      dedicatedOptimisticDirToken.epoch,
                      dedicatedOptimisticDirToken.previousDir,
                    );
                  }
                  setTaskOutcomeNotice({
                    tone: "danger",
                    text: translate("mapWorkbench.desktop.selectionMetadataUnavailable"),
                  });
                  return;
                }
                const prepId = `prep-asf-full-scene-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
                const taskId = `task-ui-${globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`}`;
                const createdAt = new Date().toISOString();
                const request = {
                  task_id: taskId,
                  resource_id: typeof frozen?.resource_id === "string" ? frozen.resource_id : activeResourceIdRef.current,
                  aoi_name: aoiLabel || translate("mapWorkbench.desktop.mapSelectedExtent"),
                  aoi_geojson: (downloadConfirmationDraft?.frozenAoiGeometry ?? null) as Record<string, unknown> | null,
                  output_root: cleanOut,
                  layout: confirmed.layout,
                  concurrency: confirmed.concurrency,
                  created_at: createdAt,
                  items,
                };
                const frozenResourceId = request.resource_id;
                const preparationSourceGeneration = sourceSwitchGenerationRef.current;
                const asfSourceBatchId = displayedBatchRef.current;
                let asfAttemptCount = 0;
                const runAsfFullScenePreparation = async () => {
                  const attemptDirToken =
                    asfAttemptCount++ === 0
                      ? dedicatedOptimisticDirToken
                      : cleanOut
                        ? beginOptimisticLastDownloadDir(cleanOut)
                        : null;
                  let prepSettledAsFailed = false;
                  const asfBaselineTaskIds = snapshotBaselineTaskIds();
                  const asfPreparation: DesktopPendingDownloadPreparation = {
                    id: prepId,
                    title: humanPreparationTitle(frozenResourceId),
                    count: items.length,
                    outputRoot: cleanOut,
                    status: "preparing",
                    createdAtMs: Date.now(),
                    createdTaskId: taskId,
                    baselineTaskIds: asfBaselineTaskIds,
                    resourceId: frozenResourceId,
                    error: undefined,
                    onRetry: () => runAsfFullScenePreparation(),
                  };
                  setPendingDownloadPreparations((prev) =>
                    prev.some((item) => item.id === prepId)
                      ? prev.map((item) => (item.id === prepId ? asfPreparation : item))
                      : [asfPreparation, ...prev],
                  );
                  setDownloadDrawerOpen(true);
                  setDownloadBusy(true);
                  try {
                    const taskRef = await createApplicationAsfFullSceneTask(request);
                    rememberLastDownloadDir(cleanOut);
                    markPendingPreparationCreated(prepId, taskRef?.task_id || taskId);
                    void taskOverviewSource.refreshNow().catch(() => {});
                    const notice = createTaskOutcomeNotice(taskRef);
                    if (notice) setTaskOutcomeNotice(notice);
                    if (confirmed.selectionScope === "checked") {
                      if (asfSourceBatchId) {
                        pruneWorkbenchCheckedSceneIds(targetIds, asfSourceBatchId);
                      } else if (sourceSwitchGenerationRef.current === preparationSourceGeneration) {
                        pruneWorkbenchCheckedSceneIds(targetIds);
                      }
                    }
                  } catch (cause) {
                    if (attemptDirToken) {
                      rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                    }
                    const message = formatBridgeErrorValue(cause);
                    const accountAction = resolveAccountActionFromError(cause, frozenResourceId);
                    prepSettledAsFailed = true;
                    setPendingDownloadPreparations((prev) =>
                      upsertFailedPendingPreparation(prev, asfPreparation, {
                        error: message,
                        actionAccountId: accountAction.actionAccountId,
                        actionLabel: accountAction.actionLabel,
                      }),
                    );
                    if (
                      message &&
                      sourceSwitchGenerationRef.current === preparationSourceGeneration &&
                      activeResourceIdRef.current === frozenResourceId
                    ) {
                      setTaskOutcomeNotice({ tone: "danger", text: message });
                    }
                  } finally {
                    if (!prepSettledAsFailed) {
                      setPendingDownloadPreparations((prev) =>
                        prev.filter((item) => !(item.id === prepId && item.status === "preparing")),
                      );
                    }
                    setDownloadBusy(false);
                  }
                };
                void runAsfFullScenePreparation();
                return;
              }
              if (targetIds.length === 0) {
                if (dedicatedOptimisticDirToken) {
                  rollbackLastDownloadDirIfEpoch(
                    dedicatedOptimisticDirToken.epoch,
                    dedicatedOptimisticDirToken.previousDir,
                  );
                }
                return;
              }
              const prepId = `prep-geodata-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
              const confirmSearchToken = searchRunTokenRef.current;
              const batchSourceGen = sourceSwitchGenerationRef.current;
              const confirmModeGen = modeSwitchGenerationRef.current;
              const confirmBatchId = displayedBatchRef.current;
              const frozenGeoSnapshot = (frozen?.frozen_geodata_snapshot ?? undefined) as
                | FrozenGeodataSnapshot
                | undefined;
              const frozenResourceId =
                frozenGeoSnapshot?.resourceId ||
                (typeof frozen?.resource_id === "string" ? frozen.resource_id : activeResourceIdRef.current);
              const frozenSelectedScenesSnapshot = downloadConfirmationDraft?.frozenSelectedScenes
                ? [...downloadConfirmationDraft.frozenSelectedScenes]
                : [];
              let geodataAttemptCount = 0;
              const runGeodataPreparation = async () => {
                const attemptDirToken =
                  geodataAttemptCount++ === 0
                    ? dedicatedOptimisticDirToken
                    : cleanOut
                      ? beginOptimisticLastDownloadDir(cleanOut)
                      : null;
                let prepSettledAsFailed = false;
                const geodataBaselineTaskIds = snapshotBaselineTaskIds();
                const geodataPreparation: DesktopPendingDownloadPreparation = {
                  id: prepId,
                  title: humanPreparationTitle(frozenResourceId),
                  count: targetIds.length,
                  outputRoot: cleanOut,
                  status: "preparing",
                  createdAtMs: Date.now(),
                  baselineTaskIds: geodataBaselineTaskIds,
                  resourceId: frozenResourceId,
                  error: undefined,
                  onRetry: () => runGeodataPreparation(),
                };
                setPendingDownloadPreparations((prev) =>
                  prev.some((item) => item.id === prepId)
                    ? prev.map((item) => (item.id === prepId ? geodataPreparation : item))
                    : [geodataPreparation, ...prev],
                );
                setDownloadDrawerOpen(true);
                setDownloadBusy(true);
                let anyGeodataSucceeded = false;
                try {
                  const batchDataset = OPEN_GEODATA_RESOURCE_TO_DATASET[frozenResourceId];
                  let handledByBackgroundBatch = false;
                  if (
                    batchDataset &&
                    canUseExternalDirectBatch(frozenResourceId, OPEN_GEODATA_RESOURCE_TO_DATASET)
                  ) {
                    const resolvedAoi = frozenGeoSnapshot?.workingAoi ?? workingAoi ?? {
                      west: -180,
                      south: -90,
                      east: 180,
                      north: 90,
                    };
                    const batchReq = buildOpenGeodataDownloadBatchRequest({
                      resourceId: frozenResourceId,
                      dataset: batchDataset,
                      targetIds,
                      outputRoot: cleanOut,
                      aoi: resolvedAoi,
                      aoiGeometry: (frozenGeoSnapshot?.workingGeometry ?? workingGeometry ?? null) as Json | null,
                      startDate: frozenGeoSnapshot?.startDate ?? startDate,
                      endDate: frozenGeoSnapshot?.endDate ?? endDate,
                      aoiLabel: frozenGeoSnapshot?.aoiLabel ?? aoiLabel,
                      orbitDirection: frozenGeoSnapshot?.orbitDirection ?? orbitDirection,
                      toolOptions: frozenGeoSnapshot?.toolOptions ?? getWorkbenchToolOptions(),
                      datasetAliases: frozenGeoSnapshot?.datasetAliases,
                      rawItemIds: frozenGeoSnapshot?.rawItemIds,
                      sceneLookup: (id) =>
                        frozenSelectedScenesSnapshot.find(
                          (s) => s.scene_id === id || s.product_key === id,
                        ) ??
                        scenesRef.current.find((s) => s.scene_id === id || s.product_key === id) ??
                        checkedScenesRef.current.get(id),
                    });
                    const batchRes: any = await submitOpenGeodataDownloadBatch(batchReq);
                    if (batchRes !== null) {
                      handledByBackgroundBatch = true;
                      if (batchRes.ok) {
                        anyGeodataSucceeded = true;
                        rememberLastDownloadDir(cleanOut);
                        if (confirmBatchId) {
                          pruneWorkbenchCheckedSceneIds(targetIds, confirmBatchId);
                        } else if (
                          searchRunTokenRef.current === confirmSearchToken &&
                          batchSourceGen === sourceSwitchGenerationRef.current &&
                          confirmModeGen === modeSwitchGenerationRef.current
                        ) {
                          pruneWorkbenchCheckedSceneIds(targetIds);
                        }
                        setPendingDownloadPreparations((prev) =>
                          prev.filter((item) => item.id !== prepId),
                        );
                        void taskOverviewSource.refreshNow().catch(() => {});
                      } else {
                        if (attemptDirToken) {
                          rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                        }
                        const errMsg =
                          typeof batchRes.error === "string" && batchRes.error.trim()
                            ? batchRes.error.trim()
                            : translate("mapWorkbench.desktop.actionFailed");
                        const accountAction = resolveAccountActionFromError(errMsg, frozenResourceId);
                        prepSettledAsFailed = true;
                        setPendingDownloadPreparations((prev) =>
                          upsertFailedPendingPreparation(prev, geodataPreparation, {
                            error: errMsg,
                            actionAccountId: accountAction.actionAccountId,
                            actionLabel: accountAction.actionLabel,
                          }),
                        );
                      }
                    }
                  }
                  if (!handledByBackgroundBatch) {
                    const succeededIds: string[] = [];
                    const failedIds: string[] = [];
                    const failureReasons: string[] = [];
                    for (const id of targetIds) {
                      if (!frozenGeoSnapshot && batchSourceGen !== sourceSwitchGenerationRef.current) break;
                      lastTriggerErrorRef.current = null;
                      const itemOk = await handleTriggerSearch({
                        forceDownload: true,
                        targetItemId: id,
                        overrideOutputDir: cleanOut,
                        frozenGeodataSnapshot: frozenGeoSnapshot,
                      });
                      if (itemOk) {
                        succeededIds.push(id);
                      } else {
                        failedIds.push(id);
                        const concreteErr = (lastTriggerErrorRef.current as string | null)?.trim();
                        if (concreteErr && !failureReasons.includes(concreteErr)) {
                          failureReasons.push(concreteErr);
                        }
                      }
                    }
                    if (succeededIds.length > 0) {
                      anyGeodataSucceeded = true;
                      rememberLastDownloadDir(cleanOut);
                    } else if (attemptDirToken) {
                      rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                    }
                    if (succeededIds.length > 0) {
                      if (confirmBatchId) {
                        pruneWorkbenchCheckedSceneIds(succeededIds, confirmBatchId);
                      } else if (
                        searchRunTokenRef.current === confirmSearchToken &&
                        batchSourceGen === sourceSwitchGenerationRef.current &&
                        confirmModeGen === modeSwitchGenerationRef.current
                      ) {
                        pruneWorkbenchCheckedSceneIds(succeededIds);
                      }
                    }
                    if (failedIds.length > 0) {
                      const errMsg =
                        failureReasons.length > 0
                          ? failureReasons.join("；")
                          : translate("mapWorkbench.desktop.actionFailed");
                      const accountAction = resolveAccountActionFromError(errMsg, frozenResourceId);
                      prepSettledAsFailed = true;
                      setPendingDownloadPreparations((prev) =>
                        upsertFailedPendingPreparation(prev, geodataPreparation, {
                          error: errMsg,
                          actionAccountId: accountAction.actionAccountId,
                          actionLabel: accountAction.actionLabel,
                        }),
                      );
                    } else {
                      setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== prepId));
                    }
                    void taskOverviewSource.refreshNow().catch(() => {});
                  }
                } catch (cause) {
                  if (!anyGeodataSucceeded && attemptDirToken) {
                    rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                  }
                  const message = cause instanceof Error && cause.message.trim()
                    ? cause.message
                    : formatBridgeErrorValue(cause);
                  const accountAction = resolveAccountActionFromError(cause, frozenResourceId);
                  prepSettledAsFailed = true;
                  setPendingDownloadPreparations((prev) =>
                    upsertFailedPendingPreparation(prev, geodataPreparation, {
                      error: message,
                      actionAccountId: accountAction.actionAccountId,
                      actionLabel: accountAction.actionLabel,
                    }),
                  );
                } finally {
                  if (!prepSettledAsFailed) {
                    setPendingDownloadPreparations((prev) =>
                      prev.filter((item) => !(item.id === prepId && item.status === "preparing")),
                    );
                  }
                  setDownloadBusy(false);
                }
              };
              void runGeodataPreparation();
              return;
            }
            const candidateProductIds = [...confirmed.selectedProductIds];
            const precheckSnapshot = {
              duplicatePolicy: downloadDuplicatePolicy,
              precheckResult: downloadPrecheckResult,
              lastCheckedTargetDir: getLastCheckedTargetDir(),
              batchId: confirmed.sourceBatchId,
              allMatching: confirmed.selectionScope === "all_matching",
              groupByTrackSubdir: confirmed.groupByTrackSubdir === true,
            };
            const agentConfirmBatchMatch =
              effectivePageRouteRef.current === "agent"
                ? findAgentBatchEntry(confirmed.sourceBatchId)
                : null;
            const frozenAoiBboxSnapshot =
              downloadConfirmationDraft?.frozenAoiBbox !== undefined
                ? (downloadConfirmationDraft.frozenAoiBbox
                    ? { ...downloadConfirmationDraft.frozenAoiBbox }
                    : null)
                : (workingAoi ? { ...workingAoi } : null);
            const frozenAoiGeometrySnapshot =
              downloadConfirmationDraft?.frozenAoiGeometry !== undefined
                ? (downloadConfirmationDraft.frozenAoiGeometry
                    ? structuredClone(downloadConfirmationDraft.frozenAoiGeometry)
                    : null)
                : (workingGeometry ? structuredClone(workingGeometry) : null);
            const frozenAoiNameSnapshot = aoiLabel;
            const frozenExtentModeSnapshot = companionStateRef.current.extentMode;
            const baseFrozenScenesSnapshot = downloadConfirmationDraft?.frozenSelectedScenes
              ? [...downloadConfirmationDraft.frozenSelectedScenes]
              : [
                  ...scenesRef.current,
                  ...Array.from(checkedScenesRef.current.values()),
                ];
            const frozenScenesSnapshot = confirmed.finalCompanionScenes?.length
              ? [...confirmed.finalCompanionScenes]
              : resolveFinalCompanionBurstScenes({
                  baseScenes: baseFrozenScenesSnapshot,
                  reconstructSafe: confirmed.reconstructSafe === true,
                  selectedProductIds: confirmed.selectedProductIds,
                  selectionScope: confirmed.selectionScope,
                  allMatchPredicate: confirmed.allMatchPredicate ?? null,
                  autoCompletedScenes: confirmed.autoCompletedScenes,
                  extraS1EsdBursts: confirmed.extraS1EsdBursts,
                });
            const includePreciseOrbit = confirmed.includePreciseOrbit
              ?? (typeof confirmed.acquisition.frozenParameters?.download_orbit === "boolean"
                ? confirmed.acquisition.frozenParameters.download_orbit
                : undefined);
            const includeGacos = confirmed.includeGacos
              ?? (typeof confirmed.acquisition.frozenParameters?.request_gacos === "boolean"
                ? confirmed.acquisition.frozenParameters.request_gacos
                : undefined);
            const companionResourceId =
              downloadConfirmationDraft?.frozenResourceId ||
              (typeof confirmed.acquisition.frozenParameters?.resource_id === "string"
                ? confirmed.acquisition.frozenParameters.resource_id
                : "") ||
              activeResourceIdRef.current;
            const nextCompanionPatch: Partial<CompanionState> = {};
            if (includePreciseOrbit !== undefined) {
              const sourceKey = typeof confirmed.acquisition.frozenParameters?.source_key === "string"
                ? confirmed.acquisition.frozenParameters.source_key
                : "";
              if (sourceKey) {
                setPreciseOrbitPreference(sourceKey, includePreciseOrbit);
              }
              setSavedCompanionOrbitPreference(companionResourceId, includePreciseOrbit);
              nextCompanionPatch.preciseOrbit = includePreciseOrbit;
            }
            if (includeGacos !== undefined) {
              setSavedCompanionGacosPreference(companionResourceId, includeGacos);
              nextCompanionPatch.gacos = includeGacos;
            }
            const confirmedIncludeDem = confirmedCompanions?.includeDem;
            const confirmedDemWgs84 =
              confirmedCompanions?.demConvertToWgs84Ellipsoid ??
              companionStateRef.current.demConvertToWgs84Ellipsoid ??
              true;
            const confirmedDemSarscape =
              confirmedCompanions?.demExportSarscape ??
              companionStateRef.current.demExportSarscape ??
              true;
            if (typeof confirmedIncludeDem === "boolean") {
              setSavedCompanionDemPreference(companionResourceId, confirmedIncludeDem);
              setSavedCompanionDemExportOptions(companionResourceId, {
                convertToWgs84Ellipsoid: confirmedDemWgs84,
                exportSarscape: confirmedDemSarscape,
              });
              nextCompanionPatch.dem = confirmedIncludeDem;
              nextCompanionPatch.demConvertToWgs84Ellipsoid = confirmedDemWgs84;
              nextCompanionPatch.demExportSarscape = confirmedDemSarscape;
            }
            if (Object.keys(nextCompanionPatch).length > 0) {
              const mergedCompanion = { ...companionStateRef.current, ...nextCompanionPatch };
              companionStateRef.current = mergedCompanion;
              setCompanionState(mergedCompanion);
            }
            const opticalParams = confirmed.acquisition.frozenParameters;
            const s2Preset = opticalParams.band_preset;
            const hlsPreset = opticalParams.band_preset;
            const opticalDelivery: OpticalConfirmationDelivery | undefined =
              confirmed.acquisition.kind === "sentinel2"
                ? {
                    kind: opticalParams.product_level === "l1c" ? "sentinel2_l1c" : "sentinel2_l2a",
                    deliveryForm:
                      opticalParams.delivery_form === "analysis_bands"
                        ? "analysis_bands"
                        : "safe_archive",
                    bandKeys: Array.isArray(opticalParams.selected_band_keys)
                      ? opticalParams.selected_band_keys.filter(
                          (value): value is string => typeof value === "string",
                        )
                      : [],
                    ...(typeof s2Preset === "string" &&
                    ["true_color", "vegetation", "all_10m", "all_reflectance", "custom"].includes(s2Preset)
                      ? { bandPreset: s2Preset as Sentinel2BandPreset }
                      : {}),
                  }
                : confirmed.acquisition.kind === "hls"
                  ? {
                      kind: "hls",
                      deliveryForm: "analysis_bands",
                      bandKeys: Array.isArray(opticalParams.selected_band_keys)
                        ? opticalParams.selected_band_keys.filter(
                            (value): value is string => typeof value === "string",
                          )
                        : [],
                      ...(typeof hlsPreset === "string" &&
                      ["true_color", "false_color", "swir", "all_bands", "custom"].includes(hlsPreset)
                        ? { bandPreset: hlsPreset as HlsBandPreset }
                        : {}),
                    }
                  : undefined;
            if (agentConfirmBatchMatch && activeAgentSessionIdRef.current && confirmed.outputRoot.trim()) {
              agentSessionManualOutputDirsRef.current.set(
                activeAgentSessionIdRef.current,
                confirmed.outputRoot.trim(),
              );
            }
            const nextConfirmedSettings = {
              batchId: confirmed.sourceBatchId,
              outputRoot: confirmed.outputRoot,
              concurrency: confirmed.concurrency,
              layout: confirmed.layout,
              ...(opticalDelivery ? { opticalDelivery } : {}),
            };
            const prepId = `prep-batch-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
            const prepResourceId = agentConfirmBatchMatch?.resourceId ?? companionResourceId;
            const prepCount =
              confirmed.selectionScope === "all_matching"
                ? (confirmed.allMatchPreview?.admissible_count ?? 1)
                : ((candidateProductIds.length + (confirmed.extraS1EsdBursts?.length ?? 0)) || 1);
            const initialCreatedAtMs = Date.now();
            const initialDeferredBaselineIds = snapshotBaselineTaskIds();
            let deferredOptimisticDirToken: OptimisticLastDownloadDirToken | null = null;
            let deferredAttemptCount = 0;
            const runDeferredConfirm = async () => {
              const attemptDirToken =
                deferredAttemptCount++ === 0
                  ? deferredOptimisticDirToken
                  : !agentConfirmBatchMatch && confirmed.outputRoot.trim()
                    ? beginOptimisticLastDownloadDir(confirmed.outputRoot.trim())
                    : null;
              let prepSettledAsFailed = false;
              const attemptBaselineIds = snapshotBaselineTaskIds();
              const attemptCreatedAtMs = Date.now();
              let deferredFallbackPreparation: DesktopPendingDownloadPreparation = {
                id: prepId,
                title: humanPreparationTitle(prepResourceId),
                count: prepCount,
                outputRoot: confirmed.outputRoot,
                status: "preparing",
                createdAtMs: attemptCreatedAtMs,
                sourceBatchId: confirmed.sourceBatchId,
                baselineTaskIds: attemptBaselineIds,
                resourceId: prepResourceId,
                error: undefined,
                onRetry: () => runDeferredConfirm(),
              };
              setPendingDownloadPreparations((prev) => {
                const existing = prev.find((item) => item.id === prepId);
                const preservedPreparing = existing?.status === "preparing" ? existing : null;
                const preparation: DesktopPendingDownloadPreparation = {
                  ...deferredFallbackPreparation,
                  createdAtMs:
                    typeof preservedPreparing?.createdAtMs === "number"
                      ? preservedPreparing.createdAtMs
                      : attemptCreatedAtMs,
                  baselineTaskIds: Array.isArray(preservedPreparing?.baselineTaskIds)
                    ? preservedPreparing.baselineTaskIds
                    : attemptBaselineIds,
                };
                deferredFallbackPreparation = preparation;
                return prev.some((item) => item.id === prepId)
                  ? prev.map((item) => (item.id === prepId ? preparation : item))
                  : [preparation, ...prev];
              });
              try {
                const duplicateResolution = await resolveDownloadIdsAfterDuplicatePolicy(
                  candidateProductIds,
                  confirmed.outputRoot,
                  {
                    ...precheckSnapshot,
                    predicate: confirmed.allMatchPredicate ?? null,
                  },
                );
                // When Sentinel-1 .SAFE reconstruction is enabled with duplicatePolicy === "skip",
                // keep ALL selected bursts in itemIds (with reacquireRequested: false) so scheduler
                // D3 local_scan reuses existing on-disk bursts in-task and assembles the complete .SAFE.
                const { itemIds, skipIds } =
                  confirmed.reconstructSafe === true && precheckSnapshot.duplicatePolicy === "skip"
                    ? { itemIds: [...candidateProductIds], skipIds: [] as string[] }
                    : duplicateResolution;
                if (confirmed.selectionScope !== "all_matching" && itemIds.length === 0) {
                  setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== prepId));
                  setTaskOutcomeNotice({
                    tone: "neutral",
                    text: translate("mapWorkbench.desktop.allSkippedExisting"),
                  });
                  return;
                }
                const mergedExcludedIds = Array.from(
                  new Set([
                    ...(confirmed.excludedProductIds ?? []),
                    ...skipIds,
                  ]),
                );
                const current = batchFor(activeResourceIdRef.current);
                if (
                  !agentConfirmBatchMatch &&
                  (displayedBatchRef.current !== confirmed.sourceBatchId ||
                    current?.batch_id !== confirmed.sourceBatchId ||
                    current.revision !== confirmed.sourceBatchRevision)
                ) {
                  if (attemptDirToken) {
                    rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                  }
                  const expiredMsg = translate("mapWorkbench.desktop.rowSelectionExpired");
                  prepSettledAsFailed = true;
                  setPendingDownloadPreparations((prev) =>
                    upsertFailedPendingPreparation(prev, deferredFallbackPreparation, {
                      error: expiredMsg,
                    }),
                  );
                  setTaskOutcomeNotice({ tone: "danger", text: expiredMsg });
                  return;
                }
                if (confirmed.selectionScope === "exact_item" && !itemIds[0]) {
                  if (attemptDirToken) {
                    rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                  }
                  const expiredMsg = translate("mapWorkbench.desktop.rowSelectionExpired");
                  prepSettledAsFailed = true;
                  setPendingDownloadPreparations((prev) =>
                    upsertFailedPendingPreparation(prev, deferredFallbackPreparation, {
                      error: expiredMsg,
                    }),
                  );
                  setTaskOutcomeNotice({ tone: "danger", text: expiredMsg });
                  return;
                }
                const execResult = await executeDownloadTask({
                  batchId: confirmed.sourceBatchId,
                  revision: confirmed.sourceBatchRevision,
                  itemIds,
                  outputRoot: confirmed.outputRoot,
                  concurrency: confirmed.concurrency,
                  layout: confirmed.layout,
                  includePreciseOrbit,
                  includeGacos,
                  gacosExtentMode: frozenExtentModeSnapshot,
                  gacosScenesSnapshot: frozenScenesSnapshot,
                  gacosStudyAreaName: frozenAoiNameSnapshot,
                  gacosStudyAreaGeometry: frozenAoiGeometrySnapshot,
                  gacosStudyAreaBbox: frozenAoiBboxSnapshot,
                  includeDem: confirmedIncludeDem === true,
                  demConvertToWgs84Ellipsoid: confirmedDemWgs84,
                  demExportSarscape: confirmedDemSarscape,
                  demExtentMode: frozenExtentModeSnapshot,
                  demTargetAoi: frozenAoiBboxSnapshot,
                  demScenesSnapshot: frozenScenesSnapshot,
                  scope: confirmed.selectionScope === "all_matching"
                    ? "all_matching"
                    : confirmed.selectionScope === "checked"
                    ? "checked"
                    : "row",
                  allMatchPredicate: confirmed.allMatchPredicate ?? null,
                  allMatchCompanionUnionBbox: confirmed.allMatchPreview?.companion_union_bbox ?? null,
                  excludedItemIds: mergedExcludedIds.length > 0 ? mergedExcludedIds : undefined,
                  selectionDigest: confirmed.allMatchPreview?.selection_digest,
                  admissibleCount: confirmed.allMatchPreview?.admissible_count,
                  overrideResourceId: agentConfirmBatchMatch?.resourceId,
                  opticalDelivery,
                  reacquireRequested: precheckSnapshot.duplicatePolicy === "overwrite",
                  reconstructSafe: confirmed.reconstructSafe === true,
                  groupByTrackSubdir: confirmed.groupByTrackSubdir === true,
                  extraS1EsdBursts: confirmed.extraS1EsdBursts,
                  preparationId: prepId,
                  managedByConfirmation: false,
                });
                if (!execResult.ok) {
                  if (attemptDirToken) {
                    rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                  }
                  if (!("needsAccount" in execResult && execResult.needsAccount)) {
                    prepSettledAsFailed = true;
                  }
                }
                if (execResult.ok && !agentConfirmBatchMatch) {
                  rememberLastDownloadDir(confirmed.outputRoot);
                }
              } catch (cause) {
                if (attemptDirToken) {
                  rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                }
                const message = cause instanceof Error && cause.message.trim()
                  ? cause.message
                  : formatBridgeErrorValue(cause);
                const accountAction = resolveAccountActionFromError(cause, prepResourceId);
                prepSettledAsFailed = true;
                setPendingDownloadPreparations((prev) =>
                  upsertFailedPendingPreparation(prev, deferredFallbackPreparation, {
                    error: message,
                    actionAccountId: accountAction.actionAccountId,
                    actionLabel: accountAction.actionLabel,
                  }),
                );
                setTaskOutcomeNotice({ tone: "danger", text: message });
              } finally {
                if (!prepSettledAsFailed) {
                  setPendingDownloadPreparations((prev) =>
                    prev.filter((item) => !(item.id === prepId && item.status === "preparing")),
                  );
                }
              }
            };
            // Non-blocking handoff: persist chosen directory, close modal and open Download Center BEFORE any await (<100ms).
            if (!agentConfirmBatchMatch && confirmed.outputRoot.trim()) {
              deferredOptimisticDirToken = beginOptimisticLastDownloadDir(confirmed.outputRoot.trim());
            }
            routeGuardRef.current.invalidateOpticalDrafts();
            setConfirmedDownloadSettings(nextConfirmedSettings);
            setPendingDownloadPreparations((prev) => [
              {
                id: prepId,
                title: humanPreparationTitle(prepResourceId),
                count: prepCount,
                outputRoot: confirmed.outputRoot,
                status: "preparing",
                createdAtMs: initialCreatedAtMs,
                sourceBatchId: confirmed.sourceBatchId,
                baselineTaskIds: initialDeferredBaselineIds,
                resourceId: prepResourceId,
                onRetry: () => runDeferredConfirm(),
              },
              ...prev,
            ]);
            setDownloadConfirmationDraft(null);
            setDownloadDrawerOpen(true);
            void runDeferredConfirm();
          }}
        />
      )}

      {/* Landsat C2 L2 (MPC) 下载确认卡：COG 文件集与 USGS .tar 归档由用户显式选择，确认后直接进入下载中心 */}
      {landsatDownloadRequest && (() => {
        const req = landsatDownloadRequest;
        const agentWsForLandsat =
          effectivePageRoute === "agent"
            ? peekAgentSessionWorkspaceState(activeAgentSessionIdRef.current)
            : null;
        const resolvedLandsatScenes = req.itemIds
          .map(
            (id) =>
              sceneByIdOrKeyMap.get(id) ??
              checkedScenesRef.current.get(id) ??
              (agentWsForLandsat ? findAgentSceneBatchOwner(agentWsForLandsat, id)?.scene : undefined)
          )
          .filter((s): s is SceneRow => Boolean(s));
        return (
          <LandsatDownloadConfirmation
            request={req}
            activeResourceId="science.landsat.c2-l2.v1"
            selectedScenes={resolvedLandsatScenes}
            duplicateMatches={downloadDuplicateMatches}
            precheckResult={downloadPrecheckResult}
            precheckLoading={downloadPrecheckLoading}
            duplicatePolicy={downloadDuplicatePolicy}
            onDuplicatePolicyChange={setDownloadDuplicatePolicy}
            onOutputRootChange={setDownloadTargetOutputDir}
            defaultOutputRoot={
              nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
              nonTemporaryOutputDir(storageRootPath)
            }
            resolveDuplicateIds={resolveDownloadIdsAfterDuplicatePolicy}
            onAllExistingSkipped={() => {
              setTaskOutcomeNotice({
                tone: "neutral",
                text: translate("mapWorkbench.results.allExistingSkipped"),
              });
            }}
            onOpenAccountSettings={(accountId) => {
              dispatchPendingAccountCardFocus(accountId);
              setLandsatDownloadRequest(null);
              setSettingsCategory("auth");
              navigate("settings");
            }}
            isCurrent={() => {
              if (req.isAgentSessionBatch) return true;
              const current = batchFor(activeResourceIdRef.current);
              return (
                sourceSwitchGenerationRef.current === req.sourceGeneration &&
                displayedBatchRef.current === req.batchContext.batch_id &&
                current?.batch_id === req.batchContext.batch_id &&
                current.revision === (req.batchContext.revision ?? 0)
              );
            }}
            onClose={() => setLandsatDownloadRequest((current) => (current === req ? null : current))}
            onDeferToDownloadCenter={(confirmed, execute, _requestId, preassignedTaskId) => {
              const initialLandsatDirToken =
                !req.isAgentSessionBatch && confirmed.outputRoot.trim()
                  ? beginOptimisticLastDownloadDir(confirmed.outputRoot.trim())
                  : null;
              const prepId = `prep-landsat-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;
              const deliveryForm = String(
                confirmed.acquisition.frozenParameters?.delivery_form ?? "complete_asset_set"
              );
              const title =
                deliveryForm === "official_archive"
                  ? "Landsat C2 L2 · 官方原始归档 (.tar)"
                  : "Landsat C2 L2 · 完整产品（展开文件集）";
              const landsatCount = confirmed.selectedProductIds.length || req.itemIds.length || 1;
              let landsatAttemptCount = 0;
              const runLandsatPreparation = async () => {
                const attemptDirToken =
                  landsatAttemptCount++ === 0
                    ? initialLandsatDirToken
                    : !req.isAgentSessionBatch && confirmed.outputRoot.trim()
                      ? beginOptimisticLastDownloadDir(confirmed.outputRoot.trim())
                      : null;
                let prepSettledAsFailed = false;
                const landsatBaselineTaskIds = snapshotBaselineTaskIds();
                const landsatPreparation: DesktopPendingDownloadPreparation = {
                  id: prepId,
                  title,
                  count: landsatCount,
                  outputRoot: confirmed.outputRoot,
                  status: "preparing",
                  createdAtMs: Date.now(),
                  ...(preassignedTaskId ? { createdTaskId: preassignedTaskId } : {}),
                  sourceBatchId: req.batchContext.batch_id,
                  baselineTaskIds: landsatBaselineTaskIds,
                  resourceId: "science.landsat.c2-l2.v1",
                  error: undefined,
                  onRetry: () => runLandsatPreparation(),
                };
                setPendingDownloadPreparations((prev) =>
                  prev.some((item) => item.id === prepId)
                    ? prev.map((item) => (item.id === prepId ? landsatPreparation : item))
                    : [landsatPreparation, ...prev],
                );
                try {
                  await execute();
                  if (!req.isAgentSessionBatch) {
                    rememberLastDownloadDir(confirmed.outputRoot);
                  }
                  if (preassignedTaskId) {
                    markPendingPreparationCreated(prepId, preassignedTaskId);
                  } else {
                    removePendingPreparation(prepId);
                  }
                  void taskOverviewSource.refreshNow().catch(() => {});
                } catch (cause) {
                  if (attemptDirToken) {
                    rollbackLastDownloadDirIfEpoch(attemptDirToken.epoch, attemptDirToken.previousDir);
                  }
                  const message =
                    cause instanceof Error && cause.message.trim()
                      ? cause.message
                      : translate("mapWorkbench.landsat.createFailed");
                  const accountAction = resolveAccountActionFromError(cause, "science.landsat.c2-l2.v1");
                  prepSettledAsFailed = true;
                  setPendingDownloadPreparations((prev) =>
                    upsertFailedPendingPreparation(prev, landsatPreparation, {
                      error: message,
                      actionAccountId: accountAction.actionAccountId,
                      actionLabel: accountAction.actionLabel,
                    }),
                  );
                  setTaskOutcomeNotice({ tone: "danger", text: message });
                } finally {
                  if (!prepSettledAsFailed) {
                    setPendingDownloadPreparations((prev) =>
                      prev.filter((item) => !(item.id === prepId && item.status === "preparing")),
                    );
                  }
                }
              };
              setDownloadDrawerOpen(true);
              void runLandsatPreparation();
            }}
            onTaskCreated={async ({ admittedIds, rejectedCount }) => {
              void taskOverviewSource.refreshNow().catch(() => {});
              if (!req.isAgentSessionBatch) {
                pruneWorkbenchCheckedSceneIds(admittedIds, req.batchContext.batch_id);
              }
              if (sourceSwitchGenerationRef.current === req.sourceGeneration) {
                const current = batchFor(activeResourceIdRef.current);
                if (
                  req.isAgentSessionBatch ||
                  (displayedBatchRef.current === req.batchContext.batch_id &&
                    current?.batch_id === req.batchContext.batch_id &&
                    current.revision === (req.batchContext.revision ?? 0))
                ) {
                  setTaskOutcomeNotice({
                    tone: "neutral",
                    text:
                      rejectedCount === 0
                        ? translate("mapWorkbench.desktop.landsatCreated")
                        : translate("mapWorkbench.desktop.landsatPartialAdmission"),
                  });
                  if (!req.isAgentSessionBatch) {
                    void refreshLoadedRowStates(
                      req.batchContext.batch_id,
                      req.batchContext.revision ?? 0
                    ).catch((refreshErr) => {
                      console.warn("Refresh batch rows after Landsat task creation error:", refreshErr);
                    });
                  }
                }
              }
            }}
          />
        );
      })()}

      {/* 光学 COG 按需 AOI 裁剪 / 近同期镶嵌弹窗 */}
      {opticalAoiClipSession && (() => {
        const session = opticalAoiClipSession;
        const sessionKey = `${session.batchId}:${session.revision}:${session.scenes.map((s) => s.scene_id).join(",")}`;
        return (
          <OpticalAoiClipModal
            key={sessionKey}
            sourceBatchId={session.batchId}
            expectedWorkbenchRevision={session.revision}
            scenes={session.scenes}
            initialOutputRoot={session.outputRoot}
            defaultOutputRoot={
              nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
              nonTemporaryOutputDir(storageRootPath)
            }
            initialConcurrency={session.concurrency}
            aoiGeometry={session.aoiGeometry}
            aoiBbox={session.aoiBbox}
            aoiLabel={session.aoiLabel}
            onClose={() => setOpticalAoiClipSession((current) => current === session ? null : current)}
            onPrecheck={precheckOpticalAoiCoverage}
            onPickDirectory={async (currentDir) => {
              const picked = await pickDirectory(
                translate("panels.opticalAoiClip.outputDirLabel"),
                currentDir || readLastDownloadDir() || undefined,
              );
              return picked && picked.ok && picked.path ? picked.path : null;
            }}
            onSubmit={async (request) => {
              const submitRouteRev = routeGuardRef.current.getRouteRevision();
              const optimisticDirToken = request.output_root?.trim()
                ? beginOptimisticLastDownloadDir(request.output_root.trim())
                : null;
              let res;
              try {
                res = await startOpticalDerivedClipOrMosaicTask(request);
              } catch (submitErr) {
                if (optimisticDirToken) {
                  rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
                }
                const missing = detectMissingComponentsFromError(submitErr);
                if (missing.length > 0) {
                  setOpticalAoiClipSession((current) => current === session ? null : current);
                  setRuntimeComponentPrompt({
                    open: true,
                    missingComponents: missing,
                    reason: "optical_aoi_clip",
                    onInstalledContinue: () => {
                      if (!routeGuardRef.current.isRouteCurrent(submitRouteRev)) return;
                      setOpticalAoiClipSession(session);
                    },
                  });
                  return;
                }
                throw submitErr;
              }
              if (!res.ok) {
                if (optimisticDirToken) {
                  rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
                }
                const missing = detectMissingComponentsFromError(res);
                if (missing.length > 0) {
                  setOpticalAoiClipSession((current) => current === session ? null : current);
                  setRuntimeComponentPrompt({
                    open: true,
                    missingComponents: missing,
                    reason: "optical_aoi_clip",
                    onInstalledContinue: () => {
                      if (!routeGuardRef.current.isRouteCurrent(submitRouteRev)) return;
                      setOpticalAoiClipSession(session);
                    },
                  });
                  return;
                }
                throw new Error(res.error || translate("mapWorkbench.landsat.createFailed"));
              }
              rememberLastDownloadDir(request.output_root);
              setOpticalAoiClipSession((current) => current === session ? null : current);
              setDownloadDrawerOpen(true);
              void taskOverviewSource.refreshNow().catch(() => {});
              setTaskOutcomeNotice({
                tone: "neutral",
                text: translate("panels.opticalAoiClip.submitCreatedNotice", {
                  path:
                    res.output_tif_paths && res.output_tif_paths.length > 1
                      ? `${res.output_tif_paths.length} 个独立 GeoTIFF（首个：${res.output_tif_paths[0]}）`
                      : res.output_tif_path || res.task_id || "",
                }),
              });
              if (sourceSwitchGenerationRef.current === session.sourceGeneration) {
                const current = batchFor(activeResourceIdRef.current);
                if (
                  displayedBatchRef.current === session.batchId
                  && current?.batch_id === session.batchId
                  && (current.revision ?? 0) === session.revision
                ) {
                  void refreshLoadedRowStates(session.batchId, session.revision).catch(() => {});
                }
              }
            }}
          />
        );
      })()}
      {/* NISAR AOI 裁剪下载工作区与确认弹窗 */}
      {nisarSubsetWorkspaceSession && !nisarSubsetConfirmation && (
        <NisarSubsetWorkspace
          key={nisarSubsetWorkspaceSession.draft.sourceBatchId + ":" + String(nisarSubsetWorkspaceSession.sourceBatchRevision)}
          initialDraft={nisarSubsetWorkspaceSession.draft}
          rows={nisarSubsetWorkspaceSession.rows}
          sourceBatchLabel={nisarSubsetWorkspaceSession.sourceBatchLabel}
          currentAoiName={nisarSubsetWorkspaceSession.currentAoiName}
          mapBbox={nisarSubsetWorkspaceSession.mapBbox}
          tiandituToken={tiandituToken}
          onClose={() => {
            setNisarSubsetWorkspaceSession(null);
            setNisarSubsetConfirmation(null);
            setNisarSubsetPrepareError(null);
          }}
          reviewBusy={nisarSubsetPrepareBusy}
          reviewError={nisarSubsetPrepareError}
          onSearchAdministrativeAoi={async (query) => {
            const result = await searchAdminBoundaries(query, "", "", "", 8, null);
            return result.ok
              ? { ok: true, results: result.results }
              : { ok: false, error: formatBridgeError(result) };
          }}
          onResolveAdministrativeAoi={async (boundary) => {
            const result = await resolveAdminBoundary(boundary);
            if ("ok" in result && result.ok === false) {
              return { ok: false, error: formatBridgeError(result) };
            }
            const resolved = result as AdminBoundary;
            const geometry = canonicalAdministrativeAoiGeometry(resolved.geometry ?? resolved.geojson);
            return geometry
              ? { ok: true, geometry }
              : { ok: false, error: "该行政区没有可用的真实多边形边界。" };
          }}
          onImportBoundary={async () => {
            const picked = await pickOpenFile("导入裁剪工作区边界", [
              "AOI boundary (*.shp;*.kml;*.kmz;*.geojson;*.json)",
            ]);
            if (!picked.ok) return { ok: false, error: formatBridgeError(picked) };
            if (!picked.path?.trim()) return { ok: false, error: "未选择边界文件。" };
            const preview = await previewAoiFile(picked.path);
            if (!preview.ok) return { ok: false, error: formatBridgeError(preview) };
            if (!preview.geojson || preview.features.length === 0) {
              return { ok: false, error: "边界文件没有可选择的 Polygon 或 MultiPolygon 要素。" };
            }
            return { ok: true, preview };
          }}
          onPreflight={async (draft) => {
            if (!draft.requestedGeometry) throw new Error("请先选择裁剪范围。");
            const result = await preflightNisarSubsetBatchV2({
              source_batch_id: draft.sourceBatchId,
              source_item_ids: nisarSubsetWorkspaceSession.rows
                .filter((row) => draft.selectedItemIds.includes(row.itemId))
                .map((row) => row.itemId),
              expected_workbench_revision: nisarSubsetWorkspaceSession.sourceBatchRevision,
              subset_draft_geometry: structuredClone(draft.requestedGeometry) as DesktopJsonObject,
            });
            if (!result.ok) throw new Error(formatBridgeError(result));
            return {
              sourceBatchId: result.preflight.source_batch_id,
              workbenchRevision: result.preflight.workbench_revision,
              eligibleItems: result.preflight.eligible_items.map((item) => ({
                sourceItemId: item.source_item_id,
                effectiveGeometry: structuredClone(item.effective_geometry),
                availableSelections: item.available_selections.map((selection) => ({
                  frequency: selection.frequency,
                  polarizations: [...selection.polarizations],
                })),
              })),
              excludedItems: result.preflight.excluded_items.map((item) => ({
                sourceItemId: item.source_item_id,
                reason: item.reason,
              })),
              commonSelections: result.preflight.common_selections.map((selection) => ({
                frequency: selection.frequency,
                polarizations: [...selection.polarizations],
              })),
            };
          }}
          onReview={handleReviewNisarSubsetDraft}
        />
      )}
      {nisarSubsetConfirmation && (
        <NisarSubsetConfirmation
          prepared={nisarSubsetConfirmation.prepared}
          outputRoot={nisarSubsetConfirmation.taskRequest.output_root}
          defaultOutputRoot={
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath)
          }
          taskRequest={nisarSubsetConfirmation.taskRequest}
          onChooseDirectory={async (currentDir) => {
            const picked = await pickDirectory(
              "选择 NISAR 裁剪任务输出目录",
              currentDir || readLastDownloadDir() || undefined,
            );
            if (!picked.ok) throw new Error(formatBridgeError(picked));
            return picked.path?.trim() || null;
          }}
          onCancel={() => setNisarSubsetConfirmation(null)}
          onConfirm={handleConfirmNisarSubsetBatch}
        />
      )}
      {nisarMultiLevelModalSession && (
        <NisarMultiLevelSubsetModal
          productLevel={nisarMultiLevelModalSession.productLevel}
          band={nisarMultiLevelModalSession.band}
          scenes={nisarMultiLevelModalSession.scenes}
          aoiBbox={workingAoi}
          aoiLabel={aoiLabel || "当前研究区"}
          initialOutputRoot={nisarMultiLevelModalSession.outputRoot}
          defaultOutputRoot={
            nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
            nonTemporaryOutputDir(storageRootPath)
          }
          batchId={nisarMultiLevelModalSession.batchId}
          batchRevision={nisarMultiLevelModalSession.batchRevision}
          rslcSelections={nisarMultiLevelModalSession.rslcSelections}
          commonRslcSelections={nisarMultiLevelModalSession.commonRslcSelections}
          onPreflightRslcBatch={
            nisarMultiLevelModalSession.batchId && typeof nisarMultiLevelModalSession.batchRevision === "number"
              ? async ({ aoiGeometry, targetSceneIds }) => {
                  const result = await preflightNisarSubsetBatchV2({
                    source_batch_id: nisarMultiLevelModalSession.batchId!,
                    source_item_ids: targetSceneIds,
                    expected_workbench_revision: nisarMultiLevelModalSession.batchRevision!,
                    subset_draft_geometry: structuredClone(aoiGeometry) as DesktopJsonObject,
                  });
                  if (!result.ok) throw new Error(formatBridgeError(result));
                  const commonFrequencies = result.preflight.common_selections.map(
                    (sel) => `Frequency ${sel.frequency}`,
                  );
                  const commonPolarizations = Array.from(
                    new Set(result.preflight.common_selections.flatMap((sel) => sel.polarizations)),
                  );
                  return {
                    eligibleCount: result.preflight.eligible_items.length,
                    excludedCount: result.preflight.excluded_items.length,
                    commonFrequencies,
                    commonPolarizations,
                  };
                }
              : undefined
          }
          onSubmitRslcBatch={async ({ frequencies: subFreqs, polarizations: subPols, aoiGeometry, outputRoot: cleanOut, estimatedSubsetBytes, targetSceneIds, concatAdjacentFrames }) => {
            const optimisticDirToken = cleanOut?.trim()
              ? beginOptimisticLastDownloadDir(cleanOut.trim())
              : null;
            let rslcSubmitted = false;
            try {
              const session = nisarMultiLevelModalSession;
              if (!session) throw new Error("NISAR 裁剪会话已失效，请重新打开。");
              const confirmSearchToken = searchRunTokenRef.current;
              const confirmSourceGen = sourceSwitchGenerationRef.current;
              const confirmModeGen = modeSwitchGenerationRef.current;
              const submitKey = JSON.stringify({
                batchId: session.batchId ?? null,
                batchRevision: session.batchRevision ?? null,
                targetSceneIds,
                frequencies: subFreqs ?? ["A"],
                polarizations: [...subPols],
                outputRoot: cleanOut,
                aoiGeometry,
              });
              let submission = nisarMultiLevelSubmittedTaskRef.current;
              if (!submission || submission.sessionKey !== submitKey) {
                if (submission?.confirmedRequest || submission?.mayHavePersistedTask) {
                  const abandoned = await abandonPendingNisarMultiLevelSubmission(submission);
                  if (abandoned.outcome === "cancel_failed") {
                    setTaskOutcomeNotice({ tone: "danger", text: abandoned.errorText });
                    throw new Error(abandoned.errorText);
                  }
                  if (abandoned.outcome === "already_active") {
                    nisarMultiLevelSubmittedTaskRef.current = null;
                    setTaskOutcomeNotice({ tone: "neutral", text: abandoned.noticeText });
                    throw new Error(abandoned.noticeText);
                  }
                  if (abandoned.outcome === "cancelled") {
                    setTaskOutcomeNotice({ tone: "neutral", text: abandoned.noticeText });
                  }
                }
                submission = {
                  sessionKey: submitKey,
                  taskId: `nisar-subset-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`,
                  createdAt: new Date().toISOString(),
                  confirmedRequest: null,
                };
                nisarMultiLevelSubmittedTaskRef.current = submission;
              }
              const { taskId, createdAt } = submission;
              if (typeof estimatedSubsetBytes === "number" && estimatedSubsetBytes > 0) {
                recordSubsetSizeEstimate({
                  taskId,
                  totalEstimatedBytes: estimatedSubsetBytes,
                });
              }
              if (session.batchId && typeof session.batchRevision === "number") {
                if (submission.confirmedRequest) {
                  await handleConfirmNisarSubsetBatch(submission.confirmedRequest, optimisticDirToken);
                } else {
                  const preparedResult = await prepareNisarSubsetBatchV2({
                    source_batch_id: session.batchId,
                    source_item_ids: targetSceneIds,
                    expected_workbench_revision: session.batchRevision,
                    subset_draft_geometry: structuredClone(aoiGeometry) as DesktopJsonObject,
                    selected_frequency: subFreqs?.[0] ?? "A",
                    selected_frequencies: subFreqs ?? ["A"],
                    selected_polarizations: [...subPols],
                    concat_adjacent_rslc_frames: concatAdjacentFrames === true,
                  });
                  if (!preparedResult.ok) throw new Error(formatBridgeError(preparedResult));
                  await handleConfirmNisarSubsetBatch(
                    {
                      source_batch_id: preparedResult.prepared.source_batch_id,
                      expected_workbench_revision: preparedResult.prepared.workbench_revision,
                      items: preparedResult.prepared.intents.map((item) => ({
                        source_item_id: item.source_item_id,
                        prepared_intent: structuredClone(item.intent),
                      })),
                      task_id: taskId,
                      output_root: cleanOut,
                      layout: sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct",
                      concurrency: sarDownloadPolicy?.max_concurrent_items || getTransferEnginePrefs().max_concurrent_tasks,
                      created_at: createdAt,
                      concat_adjacent_rslc_frames: concatAdjacentFrames === true,
                    },
                    optimisticDirToken,
                  );
                }
              } else {
                const items = session.scenes
                  .map(nisarSubsetSceneSourceFromScene)
                  .filter((item): item is NonNullable<typeof item> => Boolean(item));
                if (items.length !== targetSceneIds.length) {
                  throw new Error(translate("mapWorkbench.desktop.selectionMetadataUnavailable"));
                }
                submission.mayHavePersistedTask = true;
                const snapshot = await createNisarSubsetTaskFromScenesV2({
                  task_id: taskId,
                  resource_id: session.resourceId ?? activeResourceIdRef.current,
                  aoi_name: session.aoiName ?? aoiLabel ?? "当前研究区",
                  aoi_geojson: session.aoiGeojson ?? (aoiGeometry as Record<string, unknown>),
                  output_root: cleanOut,
                  layout: sarDownloadPolicy?.organize_by_product ? "sar_dataset_processing" : "direct",
                  concurrency: sarDownloadPolicy?.max_concurrent_items || getTransferEnginePrefs().max_concurrent_tasks,
                  created_at: createdAt,
                  subset_draft_geometry: aoiGeometry as Record<string, unknown>,
                  selected_frequency: subFreqs?.[0] ?? "A",
                  selected_frequencies: subFreqs ?? ["A"],
                  selected_polarizations: [...subPols],
                  items,
                  concat_adjacent_rslc_frames: concatAdjacentFrames === true,
                });
                if (!snapshot.ok) throw new Error(formatBridgeError(snapshot));
                const outcome = await verifyNisarSubsetTaskEnteredQueue({
                  snapshot,
                  taskId,
                  expectedOutputRoot: cleanOut,
                  minSelectedCount: 1,
                  maxSelectedCount: targetSceneIds.length,
                  readFreshOverviewTasks: () => taskOverviewSource.refreshFresh(),
                });
                if (!outcome.ready) {
                  throw new Error("NISAR 裁剪任务尚未进入可调度状态，请刷新后重试。");
                }
                nisarMultiLevelSubmittedTaskRef.current = null;
                rememberLastDownloadDir(cleanOut);
                setTaskOutcomeNotice({ tone: outcome.noticeTone, text: outcome.noticeText });
                await taskOverviewSource.refreshNow();
              }
              rslcSubmitted = true;
              if (
                concatAdjacentFrames !== true
                && groupSamePassAdjacentFrames(
                  session.scenes
                    .filter((sc) => targetSceneIds.includes(sc.scene_id))
                    .map((sc) => resolveCanonicalNisarGranuleId(sc))
                    .filter((id) => id.length > 0),
                ).length > 0
              ) {
                void writeNisarMultiframeManifest({
                  output_dir: cleanOut,
                  product_level: session.productLevel,
                  band: session.band,
                  bbox_wgs84: [
                    (aoiGeometry as any)?.bbox?.[0] ?? workingAoi?.west ?? 0,
                    (aoiGeometry as any)?.bbox?.[1] ?? workingAoi?.south ?? 0,
                    (aoiGeometry as any)?.bbox?.[2] ?? workingAoi?.east ?? 0,
                    (aoiGeometry as any)?.bbox?.[3] ?? workingAoi?.north ?? 0,
                  ],
                  granule_ids: targetSceneIds,
                }).catch(() => undefined);
              }
              if (session.batchId) {
                pruneWorkbenchCheckedSceneIds(targetSceneIds, session.batchId);
              } else if (
                searchRunTokenRef.current === confirmSearchToken &&
                sourceSwitchGenerationRef.current === confirmSourceGen &&
                modeSwitchGenerationRef.current === confirmModeGen
              ) {
                pruneWorkbenchCheckedSceneIds(targetSceneIds);
              }
            } catch (err) {
              if (!rslcSubmitted && optimisticDirToken) {
                rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
              }
              throw err;
            }
          }}
          onSubmitBackgroundBatchSubset={async ({ requests, mosaicAdjacentFrames }) => {
            const optimisticDirToken = requests[0]?.outputDir?.trim()
              ? beginOptimisticLastDownloadDir(requests[0].outputDir.trim())
              : null;
            let queued = false;
            try {
              const res = (await submitNisarSubsetDownloadBatch(
                requests.map((req) => ({
                  url: req.url,
                  granule_id: req.scene.scene_id,
                  canonical_scene_id: req.canonicalSceneId || undefined,
                  product_level: req.productLevel,
                  band: req.band,
                  bbox_wgs84: [req.bbox.west, req.bbox.south, req.bbox.east, req.bbox.north],
                  output_dir: req.outputDir,
                  frequencies: req.frequencies,
                  estimated_subset_bytes: req.estimatedSubsetBytes > 0 ? req.estimatedSubsetBytes : undefined,
                  datasets: req.datasets,
                })),
                {
                  mosaic_adjacent_frames: mosaicAdjacentFrames === true,
                  concat_adjacent_rslc_frames: false,
                },
              )) as Record<string, any> | null;
              if (!res || res.ok !== true || res.queued !== true) {
                if (optimisticDirToken) {
                  rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
                }
                return { ok: false, queued: false, error: "AOI 裁剪任务提交失败，请稍后重试。" };
              }
              queued = true;
              rememberLastDownloadDir(requests[0]?.outputDir);
              return { ok: true, queued: true };
            } catch (err) {
              if (!queued && optimisticDirToken) {
                rollbackLastDownloadDirIfEpoch(optimisticDirToken.epoch, optimisticDirToken.previousDir);
              }
              throw err;
            }
          }}
          onClose={handleCloseNisarMultiLevelModal}
          onSubmitted={async () => {
            setDownloadDrawerOpen(true);
            await taskOverviewSource.refreshNow();
          }}
        />
      )}

      {/* 存储路径未配置就地提示卡片 (复用 StatusStateCard 样式，一句话 + 一个动作，绝无声默写盘) */}
      {storageRequiredPrompt && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={translate("mapWorkbench.desktop.storageRequiredTitle")}
          className="fixed inset-0 z-[2500] flex items-center justify-center bg-black/20 p-4 transition-opacity duration-base ease-sp"
          onClick={() => {
            pendingStorageResumeRef.current = null;
            setStorageRequiredPrompt(false);
          }}
        >
          <div
            tabIndex={-1}
            className="relative bg-sp-surface border border-sp-line rounded-modal p-6 max-w-sm w-full shadow-modal outline-none"
            onClick={(e) => e.stopPropagation()}
          >
            <EmptyState
              kind="no-access"
              size="page"
              visual={<EmptyStateWireframe variant="no-access" />}
              title={translate("mapWorkbench.desktop.storageRequiredTitle")}
              description={translate("mapWorkbench.desktop.storageRequiredDescription")}
              primaryAction={{
                label: translate("mapWorkbench.desktop.openStorageSettings"),
                onClick: () => {
                  setStorageRequiredPrompt(false);
                  setSettingsCategory("storage");
                  navigate("settings");
                },
              }}
              secondaryAction={{
                label: storagePickingBusy
                  ? `${translate("mapWorkbench.desktop.chooseDirectoryDirectly")}…`
                  : translate("mapWorkbench.desktop.chooseDirectoryDirectly"),
                testId: "storage-required-pick-dir",
                disabled: storagePickingBusy,
                onClick: () => {
                  if (storagePickingBusy) return;
                  void pickAndSaveStoragePath().then((pickedPath) => {
                    if (!pickedPath) return;
                    const pending = pendingStorageResumeRef.current;
                    setStorageRequiredPrompt(false);
                    if (pending?.type === "checked") {
                      pendingStorageResumeRef.current = null;
                      void handleDownloadChecked(pickedPath);
                    } else if (pending?.type === "dem_plan") {
                      pendingStorageResumeRef.current = null;
                      void handleTriggerSearch({
                        ...pending.execOpts,
                        overrideOutputDir: pending.execOpts?.overrideOutputDir || pickedPath,
                      });
                    }
                  });
                },
              }}
              className="py-2"
            />
            <button
              type="button"
              autoFocus
              onClick={() => {
                pendingStorageResumeRef.current = null;
                setStorageRequiredPrompt(false);
              }}
              className="absolute top-3 right-3 text-sp-text-muted hover:text-sp-text cursor-pointer"
              aria-label={translate("mapWorkbench.results.close")}
              title={translate("mapWorkbench.desktop.closeEsc")}
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>
      )}

      <TopCenterToastHost />
      <ProgressNotificationHost
        tasks={c1Tasks}
        pendingPreparations={visiblePendingDownloadPreparations}
        suppressDownloads={downloadDrawerOpen || effectivePageRoute === "downloads" || inboxDrawerOpen}
        suppressAll={inboxDrawerOpen}
        readTaskIds={readNotificationTaskIds}
        onDismissTaskNotification={handleMarkTaskNotificationsRead}
        onDismissPreparation={(id) =>
          setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== id))
        }
        onOpenTask={(taskId) => {
          setDrawerFocusTask((prev) => ({ taskId, nonce: (prev?.nonce ?? 0) + 1 }));
          setDownloadDrawerOpen(true);
        }}
        onCancelTask={async (task) => {
          if (isFixtureBackend()) return;
          try {
            await taskActionRunner.run(task.task_id, "cancel", task.revision);
          } catch (err) {
            const msgZh = resolveTaskActionErrorText(
              err,
              translate("mapWorkbench.desktop.actionFailed")
            );
            setTaskOutcomeNotice({ tone: "danger", text: msgZh });
            emitTopToast({ tone: "danger", text: msgZh });
            throw err;
          } finally {
            await taskOverviewSource.refreshNow().catch(() => {});
          }
        }}
        onOpenDownloads={() => setDownloadDrawerOpen(true)}
      />

      {/* 3. 抽屉式任务与下载中心 */}
      {(hasOpenedDownloadDrawer || downloadDrawerOpen) && (
        <LazyChunkErrorBoundary compact>
          <Suspense fallback={null}>
            <DesktopDownloadDrawer
              open={downloadDrawerOpen}
              onClose={() => setDownloadDrawerOpen(false)}
              mapWorkspaceId={agentIsIsolated ? `agent:${activeAgentSessionId}` : "manual"}
              tasks={c1Tasks}
              onOpenFolder={handleOpenTaskOutput}
              focusTaskRequest={drawerFocusTask}
              onConsumeFocusTask={handleConsumeDrawerFocusTask}
              onHistoricalMutationApplied={() => taskOverviewSource.refreshNow()}
              newTaskPolicy={sarDownloadPolicy ? { concurrency: sarDownloadPolicy.max_concurrent_items,
                layout: sarDownloadPolicy.organize_by_product ? "sar_dataset_processing" : "direct" } : null}
              defaultOutputRoot={
                nonTemporaryOutputDir(sarDownloadPolicy?.default_output_root) ||
                nonTemporaryOutputDir(storageRootPath)
              }
              pendingPreparations={visiblePendingDownloadPreparations}
              onDismissPreparation={(id) => setPendingDownloadPreparations((prev) => prev.filter((item) => item.id !== id))}
              onConfigureAccount={(accountId) => {
                dispatchPendingAccountCardFocus(accountId);
                setDownloadDrawerOpen(false);
                setSettingsCategory("auth");
                navigate("settings");
              }}
              onInstallRuntimeComponents={handleOpenRuntimePromptFromTask}
              onOpenFullPage={() => {
                setDownloadDrawerOpen(false);
                navigate("downloads");
              }}
              onNavigateToWorkbench={() => {
                setDownloadDrawerOpen(false);
                navigate("workbench");
              }}
            />
          </Suspense>
        </LazyChunkErrorBoundary>
      )}

      {/* 4. 首次启动欢迎引导页（真实多源遥感影像方格 + 真实应用图标 + 语言自动识别与缓存目录设置） */}
      {!onboardingResolved && isTauriDesktopHost() && (
        <div
          data-testid="desktop-onboarding-hydrating"
          className="fixed inset-0 z-50 bg-sp-surface"
          aria-hidden="true"
        />
      )}
      <DesktopWelcomeOnboarding
        open={welcomeOnboardingOpen}
        onClose={() => {
          setWelcomeOnboardingOpen(false);
          try {
            if (typeof window !== "undefined") {
              window.localStorage.setItem(WELCOME_ONBOARDING_STORAGE_KEY, "1");
            }
          } catch {
            // ignore
          }
          void setDesktopOnboardingCompleted(true).catch(() => {});
          if (typeof window !== "undefined") {
            const search = window.location.search || "";
            const hash = window.location.hash || "";
            const suppressPrompt =
              search.includes("no_onboarding=1") ||
              hash.includes("harness") ||
              Boolean(window.navigator?.userAgent?.includes("jsdom"));
            if (!suppressPrompt) {
              try {
                if (window.localStorage.getItem(GUIDED_TOUR_STORAGE_KEY) !== "1") {
                  setGuidedTourPromptOpen(true);
                }
              } catch {
                setGuidedTourPromptOpen(true);
              }
            }
          }
        }}
        cacheDir={welcomeCacheDir}
        defaultCacheDir={welcomeDefaultCacheDir}
        installRootDir={welcomeInstallRoot}
        onPickCacheDir={handlePickWelcomeCacheDir}
        onResetCacheDir={handleResetWelcomeCacheDir}
        onOpenSettingsCategory={(cat) => {
          setSettingsCategory(cat);
          navigate("settings");
        }}
      />

      {/* 5. 主界面功能新手引导提示条与 6 步高亮交互导览 */}
      <GuidedTourPromptBanner
        open={guidedTourPromptOpen && !guidedTourOpen && !welcomeOnboardingOpen}
        onStartTour={startGuidedTour}
        onDismiss={() => {
          setGuidedTourPromptOpen(false);
          try {
            if (typeof window !== "undefined") {
              window.localStorage.setItem(GUIDED_TOUR_STORAGE_KEY, "1");
            }
          } catch {
            // ignore
          }
        }}
      />
      <DesktopGuidedTour
        open={guidedTourOpen}
        catalogSummary={guidedTourCatalogSummary}
        onStepEnter={handleGuidedTourStepEnter}
        onFinish={finishGuidedTour}
      />

      <RuntimeComponentPromptModal
        open={Boolean(runtimeComponentPrompt?.open)}
        missingComponents={runtimeComponentPrompt?.missingComponents ?? []}
        reason={runtimeComponentPrompt?.reason ?? "dem_download_convert"}
        fallbackActionLabel={runtimeComponentPrompt?.fallbackActionLabel}
        onFallbackAction={runtimeComponentPrompt?.onFallbackAction}
        onOpenRuntimeSettings={() => {
          setRuntimeComponentPrompt(null);
          setDownloadDrawerOpen(false);
          setSettingsCategory("runtime_tools");
          navigate("settings");
        }}
        onInstalledContinue={async () => {
          const cb = runtimeComponentPrompt?.onInstalledContinue;
          setRuntimeComponentPrompt(null);
          if (cb) {
            await cb();
          }
        }}
        onClose={() => setRuntimeComponentPrompt(null)}
      />
    </div>
  );
}

export default DesktopWorkbench;
