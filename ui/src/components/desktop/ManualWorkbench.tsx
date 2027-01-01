import React, { useState, useMemo, useCallback, useEffect, useSyncExternalStore } from "react";
import {
  Download,
  AlertTriangle,
  Loader2,
  Check,
  Minus,
  ChevronLeft,
  ChevronRight,
  ChevronDown,
  Info,
  X,
  Map as MapIcon,
  Trash2,
  PanelLeft,
  PanelRight,
  PanelRightClose,
  Eye,
  EyeOff,
  Scissors,
  Cloud,
  Layers,
  Clock,
  Globe,
  RefreshCw,
  MessageSquarePlus,
} from "lucide-react";
import { EmptyState } from "@/components/ui/EmptyState";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import {
  countHiddenContinentalPassSwotFootprints,
  isContinentalPassSpan,
} from "@/lib/asfFullSceneTask";
import { useNetworkProxyRetry } from "@/hooks/useNetworkProxyRetry";
import { isNetworkTransportFailure } from "@/shell/api/networkSettingsLogic";
import { EmptyStateIcon, EmptyStateWireframe } from "@/components/ui/EmptyStateVisuals";
import { StableButtonLabel } from "@/components/ui/button";
import { isNisarRslcProduct } from "@/lib/nisarSubset";
import { useVirtualList } from "@/lib/useVirtualList";
import { createSceneHoverStore } from "@/lib/sceneHoverStore";
import {
  canSceneShowMapPreview,
  useWorkbenchMapPreview,
} from "../../hooks/useWorkbenchMapPreview";
import { useSceneSwipeComparison } from "../../hooks/useSceneSwipeComparison";
import {
  buildWaybackTimelineItems,
} from "@/lib/mapTimelineLogic";
import type { WaybackSyncedResultsPayload, WaybackTimelineContext } from "./WaybackPanel";
import type { InsarMapOverlayBinding } from "./InsarMapOverlay";
import { MapTimelineBar } from "./MapTimelineBar";
import { buildIdentityIndex } from "@/shell/api/mapLinkLogic";
import { useSceneResultGrouping } from "@/hooks/useSceneResultGrouping";
import {
  SceneGroupedResultsList,
  SceneGroupingDock,
  SceneMapHiddenGroupsBanner,
  SceneSortButtons,
} from "./SceneResultGrouping";
import {
  GacosBatchPreviewPanel,
  type GacosSentinel1ImportInfo,
} from "./GacosBatchPreviewPanel";
import type { GacosBatchSubmitState } from "@/lib/companionGacosFlow";
import { cn } from "@/lib/utils";
import { notifyMapResizeSettled } from "@/lib/deferredMapResize";
import {
  getResultBatchViewStateStoreVersion,
  peekResultBatchViewState,
  setResultBatchFilterText,
  setResultBatchScrollTop,
  setResultBatchSort,
  subscribeResultBatchViewState,
  workbenchBatchViewKey,
} from "@/lib/resultBatchViewStateStore";
import type { WorkbenchMultiSourceBatch } from "@/shell/api/workbenchAgentHandoff";
import type { PlaceLabelMode } from "@/lib/mapPlaceLabels";
import { modShortcut } from "@/lib/platformShortcuts";
import type { WorkbenchPanelToggles } from "./DesktopTitlebar";
import { useI18n } from "@/i18n";
import {
  detectMissingComponentsFromError,
  type RequiredRuntimeComponentId,
  type RuntimeComponentPromptReason,
} from "@/lib/runtimeComponentRequirement";
import type { SceneRow, Bbox } from "@/lib/bridge";
import type { LocalPmTilesInfo } from "@/lib/desktopShellBridge";
import type {
  SourceDescriptor,
  SourceView,
  SearchProgress,
  RowTaskState,
  RowAction,
  AccountId,
  TypedError,
  ApplicationTask,
} from "@/shell/api/types";
import { explainErrorCode, preferCodeExplanation } from "@/shell/api/errorExplanations";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { possiblyIncompleteLabel } from "@/lib/catalogSearchCountSummary";
import {
  deliveryCounts,
  isLoading,
  isStoppedEarly,
  pageArrival,
  selectAllMatchingAvailable,
  type BatchDelivery,
} from "@/shell/api/batchDeliveryLogic";
import {
  sortScenes,
  type SortState,
  type TaskOutcomeNotice,
  selectableIds,
  headerCheckState,
  checkedSummary,
  allMatchSummary,
  checkStateInScope,
  isRowCheckedInScope,
} from "@/shell/api/resultListLogic";
import {
  applyResultQuickFilter,
  defaultSortForDomain,
  resolveEffectiveSortState,
  resolveResultListCapabilities,
  resolveResultListDomain,
  type ResultQuickFilterId,
} from "@/shell/api/resultListContract";
import { isGroupHiddenOnMap } from "@/shell/api/resultGrouping";
import {
  mapPanelMode,
  showMapButton,
  nextOverlayStateOnEscape,
  shouldMountDockedMap,
  type MapPanelMode,
} from "@/shell/api/mapPanelLogic";
import { isSourceSearchOnly } from "@/shell/api/sourceConditions";
import type { SearchFilterDraft } from "@/lib/searchFilterSchema";
import type { UnifiedSearchRequest } from "@/lib/generated/v3-contracts";
import { manualConditionsChanged } from "./manualSearchConditions";
import { shouldShowStaleBatchBanner, staleSearchBatchAgeLabel } from "@/shell/api/manualConditionsLogic";
import { WORKBENCH_LOCALE_TEXT } from "@/lib/manualWorkbenchLocale";
import { resolveSceneFocusBbox } from "@/lib/nisarSubsetEstimate";
import { CATALOG_METADATA_REGISTRY } from "@/lib/dataSourceCatalogLogic";
import { isNisarLogicalResourceId } from "@/shell/api/sarFilterProfile";
import { isNisarSceneRow } from "@/shell/api/workbenchAgentHandoff";
import { CatalogResultRow } from "./CatalogResultRow";
import { ManualConditionsPanel } from "./ManualConditionsPanel";
import type { GeeSyncedResultsPayload } from "./GeeCatalogAutocomplete";
import { LazyChunkErrorBoundary, lazyWithRetry } from "./LazyChunkErrorBoundary";
const DataSourceCatalogModal = lazyWithRetry(() =>
  import("./DataSourceCatalogModal").then((m) => ({ default: m.DataSourceCatalogModal })),
);
import { CompanionDownloadPopover } from "./CompanionDownloadPopover";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { CatalogSkeletonRows } from "@/components/ui/Skeleton";
import {
  type CompanionState,
  areScenesEligibleForSentinel1Orbit,
  getDefaultPreciseOrbit,
  getSavedCompanionOrbitPreference,
  setSavedCompanionOrbitPreference,
  getSavedCompanionDemPreference,
  getSavedCompanionGacosPreference,
  getSavedCompanionExtentMode,
  isSentinel1OrbitScene,
  isSarCompanionResource,
  calculateOrbitMatch,
  resolveAuxiliaryExtent,
  estimateGacosRequests,
} from "@/lib/companionDownloadLogic";
import {
  WorkbenchMap,
  type WorkbenchDrawMode,
  type MapLayerKey,
  type GeodataRasterOverlaySpec,
  type SyncedAgentMapLayer,
} from "@/components/WorkbenchMap";
import type { MapWorkspaceId } from "@/lib/mapLayers/unifiedTypes";
import { ORBIT_LEGEND_LABELS_EN } from "@/shell/api/orbitTerms";
import { isSettingsModalOpen } from "@/shell/api/settingsModalLayer";
import { InplaceLoginCard } from "@/shell/components/InplaceLoginCard";
import {
  collapseManualColumn,
  expandManualColumn,
  readManualColumnState,
  writeManualColumnState,
  resolveManualColumnLayout,
  resizeManualColumns,
  resetManualSplitter,
  MANUAL_COLUMN_LIMITS,
  NARROW_WORKBENCH_THRESHOLD,
  type ManualColumn,
  type ManualColumnSplitter,
} from "./manualColumnState";

export const DEFAULT_SORT_KEYS = [
  { key: "date", labelKey: "mapWorkbench.results.date" },
  { key: "relativeOrbit", label: "Path" },
  { key: "frame", label: "Frame" },
  { key: "size", labelKey: "mapWorkbench.results.size" },
] as const;

export function formatSourceSearchFailureReason(
  lastError: TypedError | null | undefined,
  fallbackSearchError: string | null | undefined,
): string | null {
  if (lastError) {
    if (lastError.code?.startsWith("ASF")) {
      const reason = formatBridgeErrorValue({ code: lastError.code, context: lastError.message_zh });
      return reason.includes(lastError.code) ? reason : `[${lastError.code}] ${reason}`;
    }
    if (lastError.code && explainErrorCode(lastError.code)) {
      return preferCodeExplanation(lastError.message_zh, lastError.code);
    }
    if (lastError.code) {
      return formatBridgeErrorValue({
        code: lastError.code,
        error: lastError.message_zh ?? undefined,
        context: lastError.message_zh ?? undefined,
      });
    }
    if (lastError.message_zh && lastError.message_zh.trim()) {
      return lastError.message_zh.trim();
    }
  }
  if (fallbackSearchError && fallbackSearchError.trim()) {
    return fallbackSearchError.trim();
  }
  return null;
}

export interface ManualWorkbenchProps {
  /** False while another shell route owns the viewport; hidden workbench listeners must stay inert. */
  isVisible?: boolean;
  layoutWidth?: number;
  onContainerRef?: (node: HTMLDivElement | null) => void;
  mapFootprintControls?: (
    selectScene: (sceneId: string) => void,
    visibleStackScenesFor?: (sceneId: string) => SceneRow[],
  ) => React.ReactNode;
  // 条件栏相关
  scientificMode: any;
  onScientificModeChange: (mode: any) => void;
  onResetParams: () => void;
  availableSources: SourceDescriptor[];
  activeResourceId: string;
  onSelectSource: (resourceId: string) => void;
  platforms?: string[];
  onPlatformsChange?: (platforms: string[]) => void;
  productType: string;
  onProductTypeChange: (productType: string) => void;
  polarizations?: string[];
  onPolarizationsChange?: (polarizations: string[]) => void;
  beamModes?: string[];
  onBeamModesChange?: (beamModes: string[]) => void;
  lookDirection?: string | null;
  onLookDirectionChange?: (lookDirection: string | null) => void;
  opticalDraft?: SearchFilterDraft;
  onOpticalDraftChange?: (draft: SearchFilterDraft) => void;
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  onReplaceAoi: (geometry: Record<string, unknown> | null, label: string, bbox: [number, number, number, number] | null) => Promise<void>;
  onImportVectorSuccess: (geometry: Record<string, unknown>, bbox: Bbox, aoiLabel: string) => void;
  aoiErrorResetRevision?: number;
  startDate: string | null;
  endDate: string | null;
  onStartDateChange: (startDate: string) => void;
  onEndDateChange: (endDate: string) => void;
  orbitDirection: any;
  onOrbitDirectionChange: (dir: any) => void;
  relativeOrbit: string | number | null;
  onRelativeOrbitChange: (ro: string) => void;
  path?: string | number | null;
  onPathChange?: (path: string) => void;
  frame: string | number | null;
  onFrameChange: (f: string) => void;
  searching: boolean;
  searchError?: string | null;
  searchErrorCode?: string | null;
  onTriggerSearch: () => void;
  onRefreshSearch?: () => void;
  activeSourceView?: SourceView | null;
  nonBatchScenesActive?: boolean;
  frozenSearchRequest?: UnifiedSearchRequest | null;
  demSource?: string;
  onDemSourceChange?: (source: string) => void;
  autoConvertEllipsoid?: boolean;
  onToggleAutoConvertEllipsoid?: () => void;
  exportSarscape?: boolean;
  onToggleExportSarscape?: () => void;
  orbitSourceType?: "current" | "local";
  onOrbitSourceTypeChange?: (type: "current" | "local") => void;
  localSlcPath?: string;
  onChangeLocalSlcPath?: (path: string) => void;
  onPickLocalSlcPath?: () => void;
  localDemPath?: string;
  onChangeLocalDemPath?: (path: string) => void;
  onPickLocalDemPath?: () => void;
  inlineToolResult?: { ok: boolean; message: string } | null;
  onDismissToolResult?: () => void;

  // 结果列相关
  searchProgress?: SearchProgress | null;
  scenes: SceneRow[];
  /** Metadata for every checked product, including rows outside the loaded prefix. */
  checkedScenes?: SceneRow[];
  sourceViewLoading?: boolean;
  sourceViewError?: string | null;
  onRetrySourceView?: () => void;
  resultTotalCount?: number;
  loadingMore?: boolean;
  loadMoreError?: string | null;
  onLoadMore?: () => void;
  onLoadAll?: () => void;
  /** #22 B slice 5: delivery state of the shown batch (loading, complete, stopped early). */
  batchDelivery?: BatchDelivery | null;
  /** A page read answered "not yet loaded"; it is read again when more rows arrive. */
  pageWaiting?: boolean;
  onCancelSearch?: () => void;
  cancellingSearch?: boolean;
  rowStates?: Map<string, RowTaskState>;
  tasksById?: Map<string, ApplicationTask>;
  taskOutcomeNotice?: TaskOutcomeNotice | null;
  onDismissTaskOutcomeNotice?: () => void;
  selectedSceneId: string | null;
  onSelectScene: (sceneId: string | null) => void;
  checkedSceneIds: Set<string>;
  onClearChecked?: () => void;
  onClearResults?: () => void;
  onToggleCheckScene: (sceneId: string) => void;
  onToggleCheckAll: () => void;
  allMatchingSelected?: boolean;
  excludedSceneIds?: Set<string>;
  onToggleSelectCurrentPage?: (pageSceneIds: string[]) => void;
  onToggleSelectAllMatching?: () => void;
  onRowAction?: (itemId: string, action: RowAction) => void;
  onDownloadChecked: () => void;
  downloadBusy: boolean;
  downloadDisabledReason?: string | null;
  creatingItemIds?: Set<string>;
  batchCreating?: boolean;
  onOpenNisarSubsetWorkspace?: () => void;
  nisarSubsetBusy?: boolean;
  nisarSubsetDisabledReason?: string | null;
  canBatchOpticalAoiClip?: boolean;
  opticalAoiClipDisabledReason?: string | null;
  onOpenBatchOpticalAoiClip?: () => void;
  onOpenHyp3Processing?: () => void;
  hyp3DisabledReason?: string | null;
  canRowOpticalAoiClip?: (scene: SceneRow) => boolean;
  onOpenRowOpticalAoiClip?: (sceneId: string) => void;

  // 地图列相关
  drawMode: WorkbenchDrawMode;
  drawActive: boolean;
  onDrawModeChange: (mode: WorkbenchDrawMode) => void;
  onDrawActiveChange: (active: boolean) => void;
  onClearLayers: () => void;
  onRectDraw: (bbox: Bbox) => void;
  onPolygonDraw: (ring: [number, number][]) => void;
  onPointDraw: (lat: number, lng: number) => void;
  mapLayerKey: MapLayerKey;
  onLayerChange: (layer: MapLayerKey) => void;
  tiandituToken?: string;
  onOpenTileDownloadWorkbench?: (suggestedTileSource: string) => void;
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  xyzTileCoverageBbox?: Bbox | null;
  onPreviewWaybackOverlay?: (overlay: GeodataRasterOverlaySpec | null) => void;
  localPmTiles?: LocalPmTilesInfo | null;
  onLocalPmTilesChange?: (info: LocalPmTilesInfo | null) => void;

  // 辅助组件浮层
  inlineLoginError?: TypedError | null;
  onCloseInlineLogin?: () => void;
  onSuccessInlineLogin?: () => Promise<void>;
  onOpenSettings?: (accountId?: AccountId) => void;
  onOpenNetworkProxySettings?: () => void;
  onOpenCatalog?: (opts?: { geeOnly?: boolean }) => void;
  companionState?: CompanionState;
  onCompanionStateChange?: (next: CompanionState) => void;
  onTriggerStandaloneCompanion?: () => void | Promise<void>;
  standaloneCompanionBusy?: boolean;
  hideMultiProviderSelector?: boolean;
  onSyncGeeResults?: (payload: GeeSyncedResultsPayload) => void;
  onSyncWaybackResults?: (payload: WaybackSyncedResultsPayload) => void;
  onPreviewGeeScene?: (scene: SceneRow) => void;
  onPreviewWaybackScene?: (scene: SceneRow) => void;
  waybackPreviewActive?: boolean;
  onWaybackPreviewActiveChange?: (active: boolean) => void;
  gacosBatchStatuses?: ReadonlyMap<number, GacosBatchSubmitState>;
  selectedGacosBatchIndices?: readonly number[] | null;
  onToggleGacosBatchIndex?: (batchIndex: number) => void;
  onSelectAllGacosBatches?: (totalBatches: number) => void;
  onRetryGacosBatch?: (batchIndex: number, dates: readonly string[]) => void;
  gacosSubmitting?: boolean;
  gacosSentinel1ImportInfo?: GacosSentinel1ImportInfo | null;
  onImportGacosFromSentinel1?: () => void;
  onJumpToGacos?: () => void;
  forceExpandSearchSignal?: number;
  onRequireRuntimeComponents?: (
    missing: RequiredRuntimeComponentId[],
    reason: RuntimeComponentPromptReason,
    onContinue?: () => void | Promise<void>
  ) => void;
  syncedAgentLayers?: readonly SyncedAgentMapLayer[];
  onToggleSyncedAgentLayer?: (layerId: string) => void;
  onRemoveSyncedAgentLayer?: (layerId: string) => void;
  /** Multi-source dataset batches held in Map Workbench (capsule bar renders only when length >= 2). */
  multiSourceBatches?: readonly WorkbenchMultiSourceBatch[];
  activeMultiSourceBatchId?: string | null;
  onSelectMultiSourceBatch?: (batchId: string) => void;
  onToggleMultiSourceBatchVisibility?: (batchId: string) => void;
  onRemoveMultiSourceBatch?: (batchId: string) => void;
  /** Explicit one-shot fitBounds request keyed by nonce (e.g., Agent → Workbench sync). */
  focusBoundsRequest?: { bbox: Bbox; nonce: number } | null;
  insarMapStageNonce?: number;
  insarMapBinding?: InsarMapOverlayBinding | null;
  cfGridInspectActive?: boolean;
  cfGridPickingTransect?: boolean;
  onCfGridMapClick?: (lat: number, lon: number) => void;
  cfGridTransectGeoJson?: Record<string, unknown> | null;
  layerManagerExtraHeaderActions?: import("react").ReactNode;
  extraMapOverlays?: import("react").ReactNode;
  /** Optional flush-bottom dock rendered strictly inside the map canvas column (below the map, above bottom edge). */
  mapBottomDock?: import("react").ReactNode;
  /** Unified layer-store workspace id; agent conversations pass their own bucket for strict isolation. */
  mapWorkspaceId?: MapWorkspaceId;
  /** Clears the DEM / geodata raster overlay from the unified layer manager. */
  onClearGeodataOverlay?: () => void;
  onSendToAgent?: () => void;
  /** True only while a splitter owns the pointer; map framebuffer resizing waits for release. */
  resizeSuspended?: boolean;
  /** Shared map display preferences synced with Agent view (strictly UI/display only, never data/results). */
  mapGlobeMode?: boolean;
  onMapGlobeModeChange?: (enabled: boolean) => void;
  mapTerrainEnabled?: boolean;
  onMapTerrainEnabledChange?: (enabled: boolean) => void;
  mapPlaceLabelMode?: PlaceLabelMode;
  onMapPlaceLabelModeChange?: (mode: PlaceLabelMode) => void;
  mapWorldBoundaryEnabled?: boolean;
  onMapWorldBoundaryEnabledChange?: (enabled: boolean) => void;
  /** When true, panel toggle icons are rendered in DesktopTitlebar instead of the local top strip. */
  panelTogglesInTitlebar?: boolean;
  /** Reports current left/right panel toggle state & callbacks to the host titlebar. */
  onPanelTogglesChange?: (toggles: WorkbenchPanelToggles) => void;
}

export function ManualWorkbench({
  isVisible = true,
  layoutWidth,
  onContainerRef,
  mapFootprintControls,
  scientificMode,
  onScientificModeChange,
  onResetParams,
  availableSources,
  activeResourceId,
  onSelectSource,
  platforms,
  onPlatformsChange,
  productType,
  onProductTypeChange,
  polarizations,
  onPolarizationsChange,
  beamModes,
  onBeamModesChange,
  lookDirection,
  onLookDirectionChange,
  opticalDraft,
  onOpticalDraftChange,
  workingAoi,
  workingGeometry,
  aoiLabel,
  onReplaceAoi,
  onImportVectorSuccess,
  aoiErrorResetRevision,
  startDate,
  endDate,
  onStartDateChange,
  onEndDateChange,
  orbitDirection,
  onOrbitDirectionChange,
  relativeOrbit,
  onRelativeOrbitChange,
  path,
  onPathChange,
  frame,
  onFrameChange,
  searching,
  searchError,
  searchErrorCode,
  onTriggerSearch,
  onRefreshSearch,
  activeSourceView,
  nonBatchScenesActive = false,
  frozenSearchRequest = null,
  demSource,
  onDemSourceChange,
  autoConvertEllipsoid,
  onToggleAutoConvertEllipsoid,
  exportSarscape,
  onToggleExportSarscape,
  orbitSourceType,
  onOrbitSourceTypeChange,
  localSlcPath,
  onChangeLocalSlcPath,
  onPickLocalSlcPath,
  localDemPath,
  onChangeLocalDemPath,
  onPickLocalDemPath,
  inlineToolResult,
  onDismissToolResult,
  searchProgress,
  scenes,
  checkedScenes,
  sourceViewLoading = false,
  sourceViewError = null,
  onRetrySourceView,
  resultTotalCount,
  loadingMore = false,
  loadMoreError,
  onLoadMore,
  onLoadAll,
  batchDelivery = null,
  pageWaiting = false,
  onCancelSearch,
  cancellingSearch = false,
  rowStates,
  tasksById,
  taskOutcomeNotice,
  onDismissTaskOutcomeNotice,
  selectedSceneId,
  onSelectScene,
  checkedSceneIds,
  onClearChecked,
  onClearResults,
  onToggleCheckScene,
  onToggleCheckAll,
  allMatchingSelected = false,
  excludedSceneIds,
  onToggleSelectCurrentPage,
  onToggleSelectAllMatching,
  onRowAction,
  onDownloadChecked,
  downloadBusy,
  downloadDisabledReason,
  creatingItemIds,
  batchCreating,
  onOpenNisarSubsetWorkspace,
  nisarSubsetBusy = false,
  nisarSubsetDisabledReason = null,
  canBatchOpticalAoiClip = false,
  opticalAoiClipDisabledReason = null,
  onOpenBatchOpticalAoiClip,
  onOpenHyp3Processing,
  hyp3DisabledReason = null,
  canRowOpticalAoiClip,
  onOpenRowOpticalAoiClip,
  drawMode,
  drawActive,
  onDrawModeChange,
  onDrawActiveChange,
  onClearLayers,
  onRectDraw,
  onPolygonDraw,
  onPointDraw,
  mapLayerKey,
  onLayerChange,
  tiandituToken = "",
  onOpenTileDownloadWorkbench,
  geodataRasterOverlay = null,
  xyzTileCoverageBbox = null,
  onPreviewWaybackOverlay,
  localPmTiles = null,
  onLocalPmTilesChange,
  inlineLoginError,
  onCloseInlineLogin,
  onSuccessInlineLogin,
  onOpenSettings,
  onOpenNetworkProxySettings,
  onOpenCatalog,
  companionState: externalCompanionState,
  onCompanionStateChange,
  onTriggerStandaloneCompanion,
  standaloneCompanionBusy = false,
  hideMultiProviderSelector = false,
  onSyncGeeResults,
  onSyncWaybackResults,
  onPreviewGeeScene,
  onPreviewWaybackScene,
  waybackPreviewActive = false,
  onWaybackPreviewActiveChange,
  gacosBatchStatuses,
  selectedGacosBatchIndices,
  onToggleGacosBatchIndex,
  onSelectAllGacosBatches,
  onRetryGacosBatch,
  gacosSubmitting = false,
  gacosSentinel1ImportInfo = null,
  onImportGacosFromSentinel1,
  onJumpToGacos,
  forceExpandSearchSignal = 0,
  onRequireRuntimeComponents,
  syncedAgentLayers = [],
  onToggleSyncedAgentLayer,
  onRemoveSyncedAgentLayer,
  multiSourceBatches = [],
  activeMultiSourceBatchId = null,
  onSelectMultiSourceBatch,
  onToggleMultiSourceBatchVisibility,
  onRemoveMultiSourceBatch,
  focusBoundsRequest = null,
  insarMapStageNonce = 0,
  insarMapBinding = null,
  cfGridInspectActive = false,
  cfGridPickingTransect = false,
  onCfGridMapClick,
  cfGridTransectGeoJson = null,
  layerManagerExtraHeaderActions,
  extraMapOverlays,
  mapBottomDock,
  mapWorkspaceId = "manual",
  onClearGeodataOverlay,
  onSendToAgent,
  resizeSuspended = false,
  mapGlobeMode,
  onMapGlobeModeChange,
  mapTerrainEnabled,
  onMapTerrainEnabledChange,
  mapPlaceLabelMode,
  onMapPlaceLabelModeChange,
  mapWorldBoundaryEnabled,
  onMapWorldBoundaryEnabledChange,
  panelTogglesInTitlebar = false,
  onPanelTogglesChange,
}: ManualWorkbenchProps) {
  const { t, locale } = useI18n();
  const L = WORKBENCH_LOCALE_TEXT[locale];
  // R3(d): 仅在真正的批次检索进行中显示搜索状态，工具模式不触发
  const isSearching = Boolean(searchProgress && !searchProgress.terminal);
  // #22 B slice 3(a): the done search froze a possibly incomplete batch.
  // #22 B slice 5: a batch cancelled, failed or interrupted after its first
  // page keeps the rows that arrived and is possibly incomplete as well.
  const possiblyIncomplete = Boolean(
    searchProgress?.terminal
      && searchProgress.stage === "done"
      && searchProgress.possibly_incomplete === true
      && searchProgress.resource_id === activeSourceView?.resource_id,
  ) || isStoppedEarly(batchDelivery);
  const deliveryLoading = isLoading(batchDelivery);
  const hasPreviousBatch = Boolean(activeSourceView?.batch_id) && !deliveryLoading;
  const localizedSourceFailureReason = formatSourceSearchFailureReason(
    activeSourceView?.last_error,
    searchError,
  );
  const combinedSearchFailureMessage = useMemo(
    () =>
      [
        localizedSourceFailureReason,
        searchError,
        activeSourceView?.last_error?.message_zh ?? null,
        inlineToolResult && !inlineToolResult.ok ? inlineToolResult.message : null,
      ]
        .filter((part): part is string => typeof part === "string" && part.trim().length > 0)
        .join(" "),
    [localizedSourceFailureReason, searchError, activeSourceView?.last_error, inlineToolResult],
  );
  const searchFailureCodes = useMemo(() => {
    const codes: string[] = [];
    if (activeSourceView?.last_error?.code) {
      codes.push(activeSourceView.last_error.code);
    }
    if (searchErrorCode && !codes.includes(searchErrorCode)) {
      codes.push(searchErrorCode);
    }
    return codes.length > 0 ? codes : null;
  }, [activeSourceView?.last_error, searchErrorCode]);
  const {
    canSwitchToSystemProxyAndRetry,
    switchingProxy: switchingSearchProxy,
    switchToSystemProxyAndRetry,
  } = useNetworkProxyRetry({
    enabled:
      !isSearching &&
      !searching &&
      Boolean(
        searchError ||
          activeSourceView?.last_error ||
          (inlineToolResult && !inlineToolResult.ok),
      ),
    context: {
      resourceId: activeSourceView?.resource_id || activeResourceId,
      demSource:
        scientificMode === "dem" || activeResourceId.startsWith("dem.")
          ? (demSource ?? null)
          : null,
      errorText: combinedSearchFailureMessage,
    },
    codes: searchFailureCodes,
    message: combinedSearchFailureMessage,
  });
  const canCheckNetworkProxySettings =
    !isSearching &&
    !searching &&
    !canSwitchToSystemProxyAndRetry &&
    Boolean(onOpenNetworkProxySettings) &&
    isNetworkTransportFailure({
      codes: searchFailureCodes,
      message: combinedSearchFailureMessage,
    });
  const totalCount = resultTotalCount ?? scenes.length;
  const counts = deliveryCounts(batchDelivery, totalCount);
  const hasLastErrorWithBatch =
    Boolean(activeSourceView?.last_error && activeSourceView?.batch_id) ||
    Boolean(searchError && counts.headline > 0);
  const hasMoreResults = scenes.length < totalCount;
  const staleBatchAgeLabel = useMemo(
    () => staleSearchBatchAgeLabel(activeSourceView?.searched_at),
    [activeSourceView?.searched_at, locale]
  );
  const showStaleBatchBanner = shouldShowStaleBatchBanner({
    searching,
    isSearching,
    deliveryLoading,
    sourceViewLoading,
    sourceViewError: Boolean(sourceViewError),
    hasLastErrorWithBatch,
    nonBatchScenesActive,
    scientificMode,
    activeResourceId,
    activeSourceViewBatchId: activeSourceView?.batch_id,
    displayedBatchId: batchDelivery?.batchId,
    headlineCount: counts.headline,
    staleAgeLabel: staleBatchAgeLabel,
  });
  const canRefreshStaleBatch =
    Boolean(workingAoi) ||
    activeResourceId === "orbit.nisar.oe.v1" ||
    activeResourceId === "orbit.copernicus.pod.v1";

  // Canonical multi-source active batch & overlays (only active when 2+ batches coexist).
  const hasMultiSourceBatches = multiSourceBatches.length >= 2;
  const activeMultiSourceBatch = useMemo(() => {
    if (!hasMultiSourceBatches) return null;
    if (activeMultiSourceBatchId) {
      const exact = multiSourceBatches.find((b) => b.batchId === activeMultiSourceBatchId);
      if (exact) return exact;
    }
    return multiSourceBatches.find((b) => b.resourceId === activeResourceId) ?? null;
  }, [hasMultiSourceBatches, multiSourceBatches, activeMultiSourceBatchId, activeResourceId]);

  const multiSourceOverlayLayers = useMemo(() => {
    if (!hasMultiSourceBatches) return [];
    return multiSourceBatches
      .filter((b) => b.batchId !== activeMultiSourceBatch?.batchId && b.visible && b.scenes.length > 0)
      .map((b) => ({
        batchId: b.batchId,
        resourceId: b.resourceId,
        sourceLabel: b.sourceLabel,
        color: b.color,
        scenes: b.scenes,
        visible: b.visible,
      }));
  }, [hasMultiSourceBatches, multiSourceBatches, activeMultiSourceBatch]);

  // Surface-namespaced batch key for SSOT per-batch view-state persistence
  // (grouping, collapse, orbit Eye/Solo visibility, sort, filter, scroll).
  const rawActiveBatchId = (
    activeMultiSourceBatch?.batchId ??
    activeSourceView?.batch_id ??
    batchDelivery?.batchId ??
    ""
  ).trim();
  const activeBatchViewKey = workbenchBatchViewKey(rawActiveBatchId);

  const viewStoreVersion = useSyncExternalStore(
    subscribeResultBatchViewState,
    getResultBatchViewStateStoreVersion,
    getResultBatchViewStateStoreVersion,
  );
  const storedBatchView = useMemo(
    () => (activeBatchViewKey ? peekResultBatchViewState(activeBatchViewKey) : null),
    [activeBatchViewKey, viewStoreVersion],
  );

  // 排序与分页状态（与 useSceneResultGrouping 同源：按 batchId 同步派生，仅显式点击排序时写入 SSOT，杜绝切批首帧竞态覆盖）
  const [localSortFallback, setLocalSortFallback] = useState<SortState>(() =>
    defaultSortForDomain(resolveResultListDomain(activeResourceId, null, scientificMode))
  );
  const setSortState = useCallback(
    (next: SortState) => {
      if (activeBatchViewKey) {
        setResultBatchSort(activeBatchViewKey, next.key, next.dir);
        return;
      }
      setLocalSortFallback(next);
    },
    [activeBatchViewKey],
  );
  const [columns, setColumns] = useState(readManualColumnState);
  const [overlayOpen, setOverlayOpen] = useState(false);
  const [viewportWidth, setViewportWidth] = useState(() =>
    typeof window !== "undefined" ? window.innerWidth : 1920
  );
  const mapButtonRef = React.useRef<HTMLButtonElement>(null);
  const containerRef = React.useRef<HTMLDivElement>(null);
  const sceneFocusNonceRef = React.useRef(0);
  const [sceneFocusBoundsRequest, setSceneFocusBoundsRequest] = useState<{
    bbox: Bbox;
    nonce: number;
  } | null>(null);
  React.useEffect(() => {
    if (!focusBoundsRequest) return;
    sceneFocusNonceRef.current = Math.max(sceneFocusNonceRef.current + 1, focusBoundsRequest.nonce);
    setSceneFocusBoundsRequest({
      bbox: focusBoundsRequest.bbox,
      nonce: sceneFocusNonceRef.current,
    });
  }, [focusBoundsRequest]);
  const handleFocusScene = useCallback((scene: SceneRow) => {
    if (isContinentalPassSpan(scene) && Boolean(workingAoi)) {
      emitTopToast({
        text: t("mapWorkbench.results.swotContinentalPassSelectedHint"),
        tone: "neutral",
      });
      return;
    }
    const bbox = resolveSceneFocusBbox(scene);
    if (!bbox) return;
    sceneFocusNonceRef.current += 1;
    setSceneFocusBoundsRequest({
      bbox,
      nonce: sceneFocusNonceRef.current,
    });
  }, [workingAoi, t]);
  const [containerWidth, setContainerWidth] = useState(layoutWidth ?? 0);
  const [draggingSplitter, setDraggingSplitter] = useState<ManualColumnSplitter | null>(null);

  React.useEffect(() => {
    if (typeof window === "undefined") return;
    const handleResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, []);

  React.useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const measure = () => setContainerWidth(container.clientWidth || layoutWidth || 0);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(container);
    return () => observer.disconnect();
  }, [layoutWidth]);

  const columnLayout = resolveManualColumnLayout(columns, containerWidth);
  const expandedColumnCount = Object.values(columnLayout.collapsed).filter((collapsed) => !collapsed).length;
  const panelMode: MapPanelMode = mapPanelMode(viewportWidth, columnLayout.collapsed.map, overlayOpen);

  const autoCollapsedResultsForXyzRef = React.useRef(false);
  const autoCollapsedNarrowSearchRef = React.useRef(false);
  const autoCollapsedNarrowResultsRef = React.useRef(false);
  const autoCollapsedForInsarRef = React.useRef<{ search: boolean; results: boolean } | null>(null);
  const handledInsarStageKeyRef = React.useRef<string | null>(null);

  React.useLayoutEffect(() => {
    const insarLayer = insarMapBinding?.layer ?? null;
    if (insarLayer) {
      const stageKey = `${insarLayer.id}:${insarMapStageNonce}`;
      if (handledInsarStageKeyRef.current === stageKey) return;
      handledInsarStageKeyRef.current = stageKey;
      setColumns((current) => {
        const prevAuto = autoCollapsedForInsarRef.current;
        autoCollapsedForInsarRef.current = {
          search: Boolean(prevAuto?.search) || !current.collapsed.search,
          results: Boolean(prevAuto?.results) || !current.collapsed.results,
        };
        if (current.collapsed.search && current.collapsed.results) {
          return current;
        }
        return {
          ...current,
          collapsed: {
            ...current.collapsed,
            search: true,
            map: false,
            results: true,
          },
        };
      });
      return;
    }
    handledInsarStageKeyRef.current = null;
    const prevAuto = autoCollapsedForInsarRef.current;
    if (!prevAuto) return;
    autoCollapsedForInsarRef.current = null;
    setColumns((current) => ({
      ...current,
      collapsed: {
        ...current.collapsed,
        search: prevAuto.search ? false : current.collapsed.search,
        results: prevAuto.results ? false : current.collapsed.results,
      },
    }));
  }, [insarMapBinding?.layer?.id, insarMapStageNonce]);

  const collapseColumn = useCallback((column: ManualColumn) => {
    if (column === "results") {
      autoCollapsedResultsForXyzRef.current = false;
      autoCollapsedNarrowResultsRef.current = false;
    } else if (column === "search") {
      autoCollapsedNarrowSearchRef.current = false;
    }
    setColumns((current) => {
      const next = collapseManualColumn(current, column);
      writeManualColumnState(next);
      return next;
    });
  }, []);

  const expandColumn = useCallback((column: ManualColumn) => {
    if (column === "results") {
      autoCollapsedResultsForXyzRef.current = false;
      autoCollapsedNarrowResultsRef.current = false;
    } else if (column === "search") {
      autoCollapsedNarrowSearchRef.current = false;
    }
    setColumns((current) => {
      let next = expandManualColumn(current, column);
      const isNarrow = containerWidth > 0 && containerWidth < NARROW_WORKBENCH_THRESHOLD;
      if (isNarrow) {
        if (column === "search" && !next.collapsed.results) {
          autoCollapsedNarrowResultsRef.current = true;
          next = collapseManualColumn(next, "results");
        } else if (column === "results" && !next.collapsed.search) {
          autoCollapsedNarrowSearchRef.current = true;
          next = collapseManualColumn(next, "search");
        }
        return next;
      }
      writeManualColumnState(next);
      return next;
    });
  }, [containerWidth]);

  const toggleSearchColumn = useCallback(() => {
    if (columnLayout.collapsed.search) {
      expandColumn("search");
    } else {
      collapseColumn("search");
    }
  }, [columnLayout.collapsed.search, expandColumn, collapseColumn]);

  const toggleResultsColumn = useCallback(() => {
    if (columnLayout.collapsed.results) {
      expandColumn("results");
    } else {
      collapseColumn("results");
    }
  }, [columnLayout.collapsed.results, expandColumn, collapseColumn]);

  const toggleSearchRef = React.useRef(toggleSearchColumn);
  toggleSearchRef.current = toggleSearchColumn;
  const toggleResultsRef = React.useRef(toggleResultsColumn);
  toggleResultsRef.current = toggleResultsColumn;

  const stableToggleSearch = useCallback(() => toggleSearchRef.current(), []);
  const stableToggleResults = useCallback(() => toggleResultsRef.current(), []);

  // Global Cmd/Ctrl+[ and Cmd/Ctrl+] shortcuts for left/right workbench sidebars.
  // Strictly ignore keystrokes when focus is inside text inputs or editable elements.
  React.useEffect(() => {
    if (!isVisible || typeof window === "undefined") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.altKey || event.shiftKey) return;
      if (!(event.metaKey || event.ctrlKey)) return;
      if (event.key !== "[" && event.key !== "]") return;
      const target = event.target as HTMLElement | null;
      if (target) {
        const tag = target.tagName;
        if (
          tag === "INPUT" ||
          tag === "TEXTAREA" ||
          tag === "SELECT" ||
          target.isContentEditable ||
          (typeof target.closest === "function" && Boolean(target.closest("[contenteditable]:not([contenteditable='false'])")))
        ) {
          return;
        }
      }
      event.preventDefault();
      if (event.key === "[") {
        toggleSearchRef.current();
      } else {
        toggleResultsRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isVisible]);

  React.useEffect(() => {
    if (forceExpandSearchSignal > 0) {
      expandColumn("search");
    }
  }, [forceExpandSearchSignal, expandColumn]);

  React.useEffect(() => {
    if (containerWidth <= 0) return;
    if (containerWidth < NARROW_WORKBENCH_THRESHOLD) {
      setColumns((current) => {
        if (current.collapsed.search || current.collapsed.results) {
          return current;
        }
        if (scenes.length > 0 || isSearching) {
          autoCollapsedNarrowSearchRef.current = true;
          return collapseManualColumn(current, "search");
        }
        autoCollapsedNarrowResultsRef.current = true;
        return collapseManualColumn(current, "results");
      });
      return;
    }

    const restoreSearch = autoCollapsedNarrowSearchRef.current;
    const restoreResults =
      autoCollapsedNarrowResultsRef.current &&
      !autoCollapsedResultsForXyzRef.current &&
      activeResourceId !== "auxiliary.xyz-tiles.v1";
    autoCollapsedNarrowSearchRef.current = false;
    autoCollapsedNarrowResultsRef.current = false;
    if (restoreSearch || restoreResults) {
      setColumns((current) => {
        let next = current;
        if (restoreSearch) next = expandManualColumn(next, "search");
        if (restoreResults) next = expandManualColumn(next, "results");
        return next;
      });
    }
  }, [containerWidth, scenes.length, isSearching, activeResourceId]);

  const [waybackTimelineCtx, setWaybackTimelineCtx] = useState<WaybackTimelineContext | null>(null);

  // 切换至非 Wayback 静态 XYZ 底图（无需右侧逐景检索清单）时临时收纳右侧结果栏；
  // 当切换至 Esri Wayback 或离场切换其他影像源时保持结果栏展开以便查看全部/当地变更期次
  React.useEffect(() => {
    if (activeResourceId === "auxiliary.xyz-tiles.v1") {
      const hasWaybackRows = scenes.some((s) => s.scene_id.startsWith("wayback::"));
      if (hasWaybackRows || waybackTimelineCtx) {
        autoCollapsedResultsForXyzRef.current = false;
        setColumns((current) => expandManualColumn(current, "results"));
        return;
      }
      setColumns((current) => {
        if (current.collapsed.results) return current;
        autoCollapsedResultsForXyzRef.current = true;
        return collapseManualColumn(current, "results");
      });
    } else if (autoCollapsedResultsForXyzRef.current) {
      autoCollapsedResultsForXyzRef.current = false;
      setColumns((current) => expandManualColumn(current, "results"));
    }
  }, [activeResourceId, scenes, waybackTimelineCtx]);

  const handleWrappedTriggerSearch = useCallback(() => {
    const isNarrow = containerWidth > 0 && containerWidth < NARROW_WORKBENCH_THRESHOLD;
    if (columns.collapsed.results || (isNarrow && !columns.collapsed.search)) {
      expandColumn("results");
    }
    onTriggerSearch();
  }, [columns.collapsed.results, columns.collapsed.search, containerWidth, expandColumn, onTriggerSearch]);

  const handleSyncedGeeResults = useCallback((payload: GeeSyncedResultsPayload) => {
    expandColumn("results");
    onSyncGeeResults?.(payload);
  }, [expandColumn, onSyncGeeResults]);

  const handleSyncedWaybackResults = useCallback((payload: WaybackSyncedResultsPayload) => {
    autoCollapsedResultsForXyzRef.current = false;
    expandColumn("results");
    onSyncWaybackResults?.(payload);
  }, [expandColumn, onSyncWaybackResults]);

  const prevSearchingRef = React.useRef(searching);
  React.useEffect(() => {
    if (!prevSearchingRef.current && searching) {
      const isNarrow = containerWidth > 0 && containerWidth < NARROW_WORKBENCH_THRESHOLD;
      if (columns.collapsed.results || (isNarrow && !columns.collapsed.search)) {
        expandColumn("results");
      }
    }
    prevSearchingRef.current = searching;
  }, [searching, columns.collapsed.results, columns.collapsed.search, containerWidth, expandColumn]);

  React.useEffect(() => {
    if (!isVisible || panelMode !== "overlay") return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        // 偏好设置打开时让位，否则捕获阶段的 stopPropagation 会吞掉设置弹窗的 Esc
        if (event.defaultPrevented || isSettingsModalOpen()) return;
        event.stopPropagation();
        setOverlayOpen((prev) => nextOverlayStateOnEscape(prev));
        mapButtonRef.current?.focus();
      }
    };
    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [isVisible, panelMode]);

  const cleanupSplitterDragRef = React.useRef<(() => void) | null>(null);

  React.useEffect(() => {
    return () => {
      cleanupSplitterDragRef.current?.();
    };
  }, []);

  const startSplitterDrag = useCallback((event: React.PointerEvent<HTMLDivElement>, splitter: ManualColumnSplitter) => {
    if (event.button !== 0) return;
    event.preventDefault();
    cleanupSplitterDragRef.current?.();

    const handle = event.currentTarget;
    const pointerId = event.pointerId;
    const prevBodyCursor = typeof document !== "undefined" ? document.body.style.cursor : "";
    const prevBodyUserSelect = typeof document !== "undefined" ? document.body.style.userSelect : "";
    if (typeof document !== "undefined") {
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";
    }
    try {
      handle.setPointerCapture(pointerId);
    } catch {
      // Pointer capture is an enhancement; window listeners still track the drag.
    }
    setDraggingSplitter(splitter);
    const startX = event.clientX;
    const initialState = columns;
    let latestState = initialState;
    let rafId: number | null = null;
    let cleanedUp = false;

    const onPointerMove = (nextEvent: PointerEvent) => {
      const deltaX = nextEvent.clientX - startX;
      if (rafId !== null) cancelAnimationFrame(rafId);
      rafId = requestAnimationFrame(() => {
        rafId = null;
        const next = resizeManualColumns(initialState, splitter, deltaX, containerWidth);
        latestState = next;
        setColumns(next);
      });
    };

    const finishDrag = (updateState: boolean) => {
      if (cleanedUp) return;
      cleanedUp = true;
      if (cleanupSplitterDragRef.current === teardownOnUnmount) {
        cleanupSplitterDragRef.current = null;
      }
      if (rafId !== null) {
        cancelAnimationFrame(rafId);
        rafId = null;
      }
      window.removeEventListener("pointermove", onPointerMove);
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
        // The pointer may already have been released.
      }
      if (updateState) {
        setDraggingSplitter(null);
        writeManualColumnState(latestState);
      }
    };

    const onDragEnd = () => finishDrag(true);
    const teardownOnUnmount = () => finishDrag(false);
    cleanupSplitterDragRef.current = teardownOnUnmount;

    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onDragEnd);
    window.addEventListener("pointercancel", onDragEnd);
    window.addEventListener("blur", onDragEnd);
    handle.addEventListener("lostpointercapture", onDragEnd);
  }, [columns, containerWidth]);

  const resizeSplitterWithKeyboard = useCallback((event: React.KeyboardEvent<HTMLDivElement>, splitter: ManualColumnSplitter) => {
    const direction = event.key === "ArrowLeft" ? -16 : event.key === "ArrowRight" ? 16 : 0;
    if (direction === 0 && event.key !== "Enter" && event.key !== "Home") return;
    event.preventDefault();
    setColumns((current) => {
      const next = direction === 0
        ? resetManualSplitter(current, splitter)
        : resizeManualColumns(current, splitter, direction, containerWidth);
      writeManualColumnState(next);
      return next;
    });
  }, [containerWidth]);

  const renderSplitter = (splitter: ManualColumnSplitter) => {
    const isSearch = splitter === "search-map";
    const column = isSearch ? "search" : "results";
    const value = columnLayout.collapsed[column] ? 36 : columnLayout.widths[column];
    return (
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label={isSearch ? t("mapWorkbench.map.resizeSearchMap") : t("mapWorkbench.map.resizeMapResults")}
        aria-valuenow={value}
        aria-valuemin={36}
        aria-valuemax={isSearch ? MANUAL_COLUMN_LIMITS.search.max : undefined}
        aria-valuetext={columnLayout.collapsed[column] ? t("mapWorkbench.map.collapsedValue") : t("mapWorkbench.map.pixelsValue", { value })}
        tabIndex={0}
        onPointerDown={(event) => startSplitterDrag(event, splitter)}
        onKeyDown={(event) => resizeSplitterWithKeyboard(event, splitter)}
        onDoubleClick={() => setColumns((current) => {
          const next = resetManualSplitter(current, splitter);
          writeManualColumnState(next);
          return next;
        })}
        className="group relative z-40 flex h-full w-2 shrink-0 cursor-col-resize items-center justify-center select-none outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
      >
        <div className={cn(
          "h-full w-px transition-colors duration-fast ease-sp",
          draggingSplitter === splitter ? "bg-sp-accent w-0.5" : "bg-transparent group-hover:bg-sp-line group-focus-visible:bg-sp-line",
        )} />
      </div>
    );
  };

  // 失败原因展开状态管理（以 scene_id 为键）
  const [expandedFailureSceneIds, setExpandedFailureSceneIds] = useState<Set<string>>(new Set());
  const handleToggleFailureExpand = useCallback((sceneId: string) => {
    setExpandedFailureSceneIds((prev) => {
      const next = new Set(prev);
      if (next.has(sceneId)) next.delete(sceneId);
      else next.add(sceneId);
      return next;
    });
  }, []);

  const activeSourceDesc = useMemo(
    () => availableSources.find((s) => s.resource_id === activeResourceId) || null,
    [availableSources, activeResourceId]
  );
  const activeSourceFamily = useMemo(() => {
    if (activeSourceDesc?.family) return activeSourceDesc.family;
    const category = CATALOG_METADATA_REGISTRY[activeResourceId]?.category;
    if (category === "primary-optical") return "optical";
    if (category === "primary-dem") return "dem";
    if (
      category === "primary-thematic" ||
      category === "auxiliary-atmospheric" ||
      category === "auxiliary-geodesy" ||
      category === "auxiliary-orbit" ||
      category === "gee-catalog"
    ) {
      return "open";
    }
    if (category === "primary-sar") return "sar";
    const lower = activeResourceId.toLowerCase();
    if (lower.startsWith("dem.")) return "dem";
    if (
      lower.startsWith("orbit.") ||
      lower.startsWith("atmospheric.") ||
      lower.startsWith("auxiliary.") ||
      lower.startsWith("event.") ||
      lower.startsWith("geodesy.") ||
      lower.startsWith("ionospheric.") ||
      lower.startsWith("science.gee.")
    ) {
      return "open";
    }
    return "sar";
  }, [activeSourceDesc, activeResourceId]);
  const conditionDraft = {
    resourceId: activeResourceId,
    aoiGeometry: workingGeometry,
    aoiName: aoiLabel,
    startDate,
    endDate,
    platforms,
    productType,
    polarizations,
    beamModes,
    lookDirection,
    orbitDirection: orbitDirection || "all",
    relativeOrbit,
    path,
    frame,
    opticalDraft,
  };
  const conditionsChanged = manualConditionsChanged(frozenSearchRequest, conditionDraft);
  const [catalogOpen, setCatalogOpen] = useState(false);
  const [catalogGeeOnly, setCatalogGeeOnly] = useState(false);
  const [companionPopoverOpen, setCompanionPopoverOpen] = useState(false);
  const [internalCompanionState, setInternalCompanionState] = useState<CompanionState>(() => ({
    preciseOrbit: getSavedCompanionOrbitPreference(activeResourceId) ?? getDefaultPreciseOrbit(activeResourceId),
    dem: getSavedCompanionDemPreference(activeResourceId),
    gacos: getSavedCompanionGacosPreference(activeResourceId),
    extentMode: getSavedCompanionExtentMode(activeResourceId),
  }));
  const companionState = externalCompanionState ?? internalCompanionState;
  const setCompanionState = useCallback(
    (next: CompanionState | ((prev: CompanionState) => CompanionState)) => {
      const resolved = typeof next === "function" ? next(companionState) : next;
      if (onCompanionStateChange) {
        onCompanionStateChange(resolved);
      } else {
        setInternalCompanionState(resolved);
      }
    },
    [companionState, onCompanionStateChange]
  );

  useEffect(() => {
    const savedOrbit = getSavedCompanionOrbitPreference(activeResourceId);
    const savedDem = getSavedCompanionDemPreference(activeResourceId);
    const savedGacos = getSavedCompanionGacosPreference(activeResourceId);
    const savedExtent = getSavedCompanionExtentMode(activeResourceId);
    setCompanionState((prev) => ({
      ...prev,
      preciseOrbit: savedOrbit ?? getDefaultPreciseOrbit(activeResourceId),
      dem: savedDem,
      gacos: savedGacos,
      extentMode: savedExtent,
    }));
  }, [activeResourceId]);

  const checkedScenesList = useMemo(() => {
    return scenes.filter((s) => checkedSceneIds.has(s.scene_id));
  }, [scenes, checkedSceneIds]);

  const orbitMatch = useMemo(() => {
    return calculateOrbitMatch(checkedScenesList, activeResourceId);
  }, [checkedScenesList, activeResourceId]);

  const gacosEstimate = useMemo(() => {
    const eff = resolveAuxiliaryExtent(companionState.extentMode, workingAoi, checkedScenesList);
    return estimateGacosRequests(checkedScenesList, eff);
  }, [checkedScenesList, companionState.extentMode, workingAoi]);

  const isNisarSource = useMemo(
    () =>
      scientificMode !== "gee"
      && (
        isNisarLogicalResourceId(activeResourceId)
        || scenes.some((s) => isNisarRslcProduct(s.sar_product) || isNisarSceneRow(s))
      ),
    [scientificMode, activeResourceId, scenes],
  );
  const isSentinel1 =
    scientificMode !== "gee" &&
    areScenesEligibleForSentinel1Orbit(scenes, activeResourceId);
  const isSarCompanion =
    scientificMode !== "gee" && isSarCompanionResource(activeResourceId, activeSourceFamily);
  const showCompanionPopover =
    isSarCompanion && activeResourceId !== "atmospheric.gacos.ztd.v1";
  useEffect(() => {
    if (!showCompanionPopover || scenes.length === 0) {
      setCompanionPopoverOpen(false);
    }
  }, [showCompanionPopover, scenes.length]);
  // A newly shown batch starts on its first page, and its live batchId drives map/row quicklooks before sourceViews hydrates.
  const shownBatchId = batchDelivery?.batchId ?? activeSourceView?.batch_id ?? null;

  const companionButtonLabel = useMemo(() => {
    const items: string[] = [];
    if (companionState.preciseOrbit && isSentinel1) items.push(t("panels.companionDownload.preciseOrbitTitle"));
    if (companionState.dem) items.push("DEM");
    if (companionState.gacos) items.push("GACOS");
    if (items.length === 0) return t("panels.companionDownload.companionButtonText");
    if (items.length === 1) return t("panels.companionDownload.companionButtonTextSingle", { name: items[0] });
    return t("panels.companionDownload.companionButtonTextMultiple", { count: items.length });
  }, [companionState, isSentinel1, t]);

  useEffect(() => {
    const handleGlobalCatalogKey = (e: KeyboardEvent) => {
      if (onOpenCatalog || e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCatalogGeeOnly(scientificMode === "gee");
        setCatalogOpen((prev) => !prev);
      }
    };
    window.addEventListener("keydown", handleGlobalCatalogKey);
    return () => window.removeEventListener("keydown", handleGlobalCatalogKey);
  }, [onOpenCatalog, scientificMode]);

  const isSearchOnly = useMemo(
    () => isSourceSearchOnly(activeResourceId),
    [activeResourceId]
  );
  const resultListCapabilities = useMemo(
    () =>
      resolveResultListCapabilities({
        resourceId: activeResourceId,
        sourceFamily: activeSourceFamily,
        scientificMode,
        scenes,
      }),
    [activeResourceId, activeSourceFamily, scientificMode, scenes, locale]
  );
  const {
    supportsStackGrouping,
    supportsTrackGrouping,
    defaultSort,
    sortKeys: availableSortKeys,
    quickFilters,
  } = resultListCapabilities;
  const [localQuickFilter, setLocalQuickFilter] = useState<ResultQuickFilterId>("all");
  const prevSortDomainRef = React.useRef(resultListCapabilities.domain);
  React.useEffect(() => {
    if (prevSortDomainRef.current !== resultListCapabilities.domain) {
      prevSortDomainRef.current = resultListCapabilities.domain;
      if (!activeBatchViewKey) {
        setLocalSortFallback(defaultSort);
      }
    }
  }, [activeBatchViewKey, resultListCapabilities.domain, defaultSort]);

  const rawResultQuickFilter: ResultQuickFilterId = activeBatchViewKey
    ? ((storedBatchView?.filterText as ResultQuickFilterId | undefined) ?? "all")
    : localQuickFilter;

  const setResultQuickFilter = useCallback(
    (nextOrUpdater: ResultQuickFilterId | ((prev: ResultQuickFilterId) => ResultQuickFilterId)) => {
      const currentVal: ResultQuickFilterId = activeBatchViewKey
        ? ((peekResultBatchViewState(activeBatchViewKey)?.filterText as ResultQuickFilterId | undefined) ?? "all")
        : localQuickFilter;
      const nextVal = typeof nextOrUpdater === "function" ? nextOrUpdater(currentVal) : nextOrUpdater;
      if (activeBatchViewKey) {
        setResultBatchFilterText(activeBatchViewKey, nextVal);
      } else {
        setLocalQuickFilter(nextVal);
      }
    },
    [activeBatchViewKey, localQuickFilter],
  );

  const activeQuickFilter: ResultQuickFilterId =
    rawResultQuickFilter !== "all" && quickFilters.some((f) => f.id === rawResultQuickFilter)
      ? rawResultQuickFilter
      : "all";

  const filteredScenes = useMemo(
    () => applyResultQuickFilter(scenes, activeQuickFilter),
    [scenes, activeQuickFilter]
  );

  const sortState: SortState = activeBatchViewKey
    ? storedBatchView?.sortBy && storedBatchView?.sortDir
      ? { key: storedBatchView.sortBy, dir: storedBatchView.sortDir }
      : defaultSort
    : localSortFallback;

  // 客户端排序与分页（绝不自动回写 store 覆盖目标批次已存排序）
  const effectiveSort = useMemo(
    () => resolveEffectiveSortState(sortState, availableSortKeys, defaultSort),
    [sortState, availableSortKeys, defaultSort]
  );

  const sortedScenes = useMemo(() => {
    return sortScenes(filteredScenes, effectiveSort.key, effectiveSort.dir);
  }, [filteredScenes, effectiveSort.key, effectiveSort.dir]);

  // 累加列表展示：首个 250 景前缀到达后即就绪，后续由用户点击「加载下一页」或「加载全部」累加进当前列表与地图。
  const arrival = activeQuickFilter === "all"
    ? pageArrival(scenes.length, 1, counts.pageable)
    : "ready";
  const showSearchProgressSpinner = useDelayedFlag(isSearching || deliveryLoading);
  const showBatchCreatingSpinner = useDelayedFlag(Boolean(downloadBusy || batchCreating));
  const showNisarSubsetSpinner = useDelayedFlag(nisarSubsetBusy);
  const showSourceViewSkeleton = useDelayedFlag(sourceViewLoading);
  const showResultPageSkeleton = useDelayedFlag(arrival !== "ready" && !loadMoreError);
  const showLoadMoreSpinner = useDelayedFlag(loadingMore);

  React.useEffect(() => {
    if (sourceViewLoading || sourceViewError || arrival === "ready" || loadingMore || loadMoreError || pageWaiting) return;
    onLoadMore?.();
  }, [arrival, loadingMore, loadMoreError, pageWaiting, onLoadMore, scenes.length, sourceViewLoading, sourceViewError]);

  // 可选行与三态表头复选框计算（当前已加载列表 / 全部匹配）
  const allMatchState = useMemo(
    () => (allMatchingSelected ? { active: true, excludedIds: excludedSceneIds ?? new Set<string>() } : null),
    [allMatchingSelected, excludedSceneIds],
  );
  const pageSelectable = useMemo(() => {
    return selectableIds(sortedScenes, rowStates || new Map());
  }, [sortedScenes, rowStates]);
  const pageCheckState = useMemo(() => {
    return checkStateInScope(pageSelectable, checkedSceneIds, allMatchState);
  }, [pageSelectable, checkedSceneIds, allMatchState]);
  const selectable = useMemo(() => {
    return selectableIds(filteredScenes, rowStates || new Map());
  }, [filteredScenes, rowStates]);

  const checkState = useMemo(() => {
    return checkStateInScope(selectable, checkedSceneIds, allMatchState);
  }, [checkedSceneIds, selectable, allMatchState]);

  const summary = useMemo(() => {
    return allMatchingSelected
      ? allMatchSummary(counts.headline, scenes, rowStates || new Map(), excludedSceneIds ?? new Set())
      : checkedSummary(checkedScenes ?? scenes, checkedSceneIds);
  }, [allMatchingSelected, counts.headline, scenes, rowStates, excludedSceneIds, checkedScenes, checkedSceneIds, locale]);

  const rightBadgeCount = Math.max(counts.headline, scenes.length, summary.count);

  React.useEffect(() => {
    if (!onPanelTogglesChange) return;
    onPanelTogglesChange({
      leftOpen: !columnLayout.collapsed.search,
      onToggleLeft: stableToggleSearch,
      rightOpen: !columnLayout.collapsed.results,
      onToggleRight: stableToggleResults,
      rightBadgeCount,
    });
  }, [
    onPanelTogglesChange,
    columnLayout.collapsed.search,
    columnLayout.collapsed.results,
    rightBadgeCount,
    stableToggleSearch,
    stableToggleResults,
  ]);

  // W5-3e: 悬停高亮、同轨同幅分堆、快视图与点选定位（统一复用 useWorkbenchMapPreview）
  const [adminPreviewGeometry, setAdminPreviewGeometry] = useState<Record<string, unknown> | null>(null);
  // 共享 SSOT 三态分组坞（平铺 / 同幅 / 同轨）+ 组级地图范围显隐（Eye / Solo）
  const grouping = useSceneResultGrouping({
    batchId: activeBatchViewKey || null,
    scenes: sortedScenes,
    mapBaseScenes: filteredScenes,
    supportsStackGrouping,
    supportsTrackGrouping,
    visibilityResetKey: activeBatchViewKey
      ? activeQuickFilter
      : `${activeResourceId}::${shownBatchId ?? ""}::${activeQuickFilter}`,
    isSearching: Boolean(searching || isSearching),
    autoExpandSceneId: selectedSceneId,
  });
  const {
    effectiveGroupingMode,
    setGroupingMode,
    groups: groupedSarStacks,
    collapsedKeys: collapsedStackKeys,
    toggleGroupCollapse: toggleStackCollapse,
    canToggleAllGroups: canToggleAllStacks,
    allGroupsCollapsed: allSarStacksCollapsed,
    handleToggleAllGroups: handleToggleAllStacks,
    toggleAllGroupsTitle: toggleAllStacksTitle,
    groupMapVisibility,
    hiddenMapGroupCount,
    soloGroup: soloGroupObj,
    mapVisibleScenes,
    filterVisibleStackScenes,
    handleToggleGroupMapVisibility,
    handleToggleGroupMapSolo,
    handleRestoreAllMapGroups,
  } = grouping;

  const multiSourceActiveLegend = useMemo(() => {
    if (!hasMultiSourceBatches || !activeMultiSourceBatch) return null;
    if (!activeMultiSourceBatch.visible || mapVisibleScenes.length === 0) return null;
    return {
      batchId: activeMultiSourceBatch.batchId,
      sourceLabel: activeMultiSourceBatch.sourceLabel,
      color: activeMultiSourceBatch.color,
      sceneCount: mapVisibleScenes.length,
      visible: activeMultiSourceBatch.visible,
    };
  }, [hasMultiSourceBatches, activeMultiSourceBatch, mapVisibleScenes.length]);

  const {
    mapPreviewEnabled,
    setMapPreviewEnabled,
    pinnedPreviewIds,
    pinnedPreviews,
    togglePinPreviewScene,
    clearPinnedPreviews,
    removePinnedPreview,
    handlePinnedPreviewError,
    hoveredSceneId,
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
    scenes: filteredScenes,
    selectableScenes: sortedScenes,
    selectedSceneId,
    batchId: shownBatchId,
    onSelectScene,
    explicitToggleMode: true,
    autoPinFewScenes: activeResourceId !== "auxiliary.xyz-tiles.v1",
    autoPinSourceScenes: scenes,
    autoPinReady: !isSearching && !deliveryLoading && activeQuickFilter === "all" && counts.headline <= 4,
  });

  const visibleStackScenesFor = useCallback(
    (sceneId: string) => filterVisibleStackScenes(stackScenesFor(sceneId)),
    [filterVisibleStackScenes, stackScenesFor]
  );

  // External hover store keeps pointer-move hover state out of ManualWorkbench React state.
  const sceneHoverStoreRef = React.useRef<ReturnType<typeof createSceneHoverStore> | null>(null);
  if (sceneHoverStoreRef.current === null) {
    sceneHoverStoreRef.current = createSceneHoverStore();
  }
  const identityIndexRef = React.useRef(identityIndex);
  identityIndexRef.current = identityIndex;
  const hoveredFromRowIdRef = React.useRef<string | null>(null);
  const handleHoverSceneChange = useCallback((id: string | null) => {
    const resolved = id ? (identityIndexRef.current.toIdentity.get(id) ?? id) : null;
    hoveredFromRowIdRef.current = resolved;
    sceneHoverStoreRef.current?.setHoveredSceneId(resolved);
  }, []);
  const handleSelectSceneRow = useCallback((id: string) => {
    onSelectScene(id || null);
  }, [onSelectScene]);
  const resultsScrollRef = React.useRef<HTMLDivElement | null>(null);
  const [resultsScrollEl, setResultsScrollEl] = useState<HTMLDivElement | null>(null);
  const setResultsScrollRef = useCallback((el: HTMLDivElement | null) => {
    resultsScrollRef.current = el;
    setResultsScrollEl((prev) => (prev === el ? prev : el));
  }, []);
  const firstSceneId = scenes[0]?.scene_id ?? null;
  const activeBatchResetKey = `${activeResourceId}::${activeSourceView?.batch_id ?? ""}::${firstSceneId ?? ""}`;

  // Flattened virtual row model supporting both grouped SAR stacks and flat scene lists.
  type VirtualResultRow =
    | {
        kind: "stack-header";
        key: string;
        stack: NonNullable<typeof groupedSarStacks>[number];
      }
    | {
        kind: "stack-scene";
        key: string;
        stackKey: string;
        groupHiddenOnMap: boolean;
        scene: SceneRow;
        sIdx: number;
      }
    | {
        kind: "scene";
        key: string;
        scene: SceneRow;
        idx: number;
      };

  const virtualResultRows = useMemo<VirtualResultRow[]>(() => {
    const rows: VirtualResultRow[] = [];
    if (groupedSarStacks) {
      for (const stack of groupedSarStacks) {
        rows.push({ kind: "stack-header", key: `stack-header::${stack.key}`, stack });
        if (!collapsedStackKeys.has(stack.key)) {
          const hiddenOnMap = isGroupHiddenOnMap(groupMapVisibility, stack.key);
          for (let sIdx = 0; sIdx < stack.items.length; sIdx += 1) {
            const scene = stack.items[sIdx];
            rows.push({
              kind: "stack-scene",
              key: `stack-scene::${stack.key}::${scene.scene_id}`,
              stackKey: stack.key,
              groupHiddenOnMap: hiddenOnMap,
              scene,
              sIdx,
            });
          }
        }
      }
    } else {
      for (let idx = 0; idx < sortedScenes.length; idx += 1) {
        const scene = sortedScenes[idx];
        rows.push({ kind: "scene", key: `scene::${scene.scene_id}`, scene, idx });
      }
    }
    return rows;
  }, [groupedSarStacks, collapsedStackKeys, groupMapVisibility, sortedScenes]);

  const sceneIdToVirtualIndex = useMemo(() => {
    const map = new Map<string, number>();
    for (let i = 0; i < virtualResultRows.length; i += 1) {
      const row = virtualResultRows[i];
      if (row.kind === "scene" || row.kind === "stack-scene") {
        map.set(row.scene.scene_id, i);
      }
    }
    return map;
  }, [virtualResultRows]);

  const estimateResultRowSize = useCallback(
    (index: number) => (virtualResultRows[index]?.kind === "stack-header" ? 36 : 96),
    [virtualResultRows],
  );
  const getResultRowKey = useCallback(
    (index: number) => virtualResultRows[index]?.key ?? index,
    [virtualResultRows],
  );
  const resultsVirtualList = useVirtualList({
    count: virtualResultRows.length,
    getScrollElement: () => resultsScrollRef.current,
    scrollElement: resultsScrollEl,
    estimateSize: estimateResultRowSize,
    getItemKey: getResultRowKey,
    overscan: 6,
  });

  // Clear row-initiated hover state when virtual scrolling, filtering, sorting,
  // collapsing a SAR stack, clearing results, or collapsing the results pane
  // unmounts the hovered row without firing `onMouseLeave`.
  React.useEffect(() => {
    const hoveredRowId = hoveredFromRowIdRef.current;
    if (!hoveredRowId) return;
    const store = sceneHoverStoreRef.current;
    if (!store || store.getSnapshot() !== hoveredRowId) {
      hoveredFromRowIdRef.current = null;
      return;
    }
    if (columnLayout.collapsed.results) {
      hoveredFromRowIdRef.current = null;
      store.setHoveredSceneId(null);
      return;
    }
    let stillRendered = false;
    for (const vItem of resultsVirtualList.virtualItems) {
      const row = virtualResultRows[vItem.index];
      if (!row || (row.kind !== "scene" && row.kind !== "stack-scene")) continue;
      const identity = identityIndexRef.current.toIdentity.get(row.scene.scene_id) ?? row.scene.scene_id;
      if (identity === hoveredRowId) {
        stillRendered = true;
        break;
      }
    }
    if (!stillRendered) {
      hoveredFromRowIdRef.current = null;
      store.setHoveredSceneId(null);
    }
  }, [resultsVirtualList.virtualItems, virtualResultRows, columnLayout.collapsed.results]);

  const restoringScrollRef = React.useRef(false);
  const lastRestoredScrollBatchKeyRef = React.useRef<string>("");
  React.useLayoutEffect(() => {
    if (!isVisible) return;
    const el = resultsScrollRef.current;
    if (!el) return;
    const savedScrollTop = activeBatchViewKey
      ? (peekResultBatchViewState(activeBatchViewKey)?.scrollTop ?? 0)
      : 0;
    const targetKey = `${activeBatchResetKey}::${activeBatchViewKey}`;
    // Wait until the virtual list has measured/expanded enough height when restoring a non-zero scrollTop.
    if (
      savedScrollTop > 0 &&
      virtualResultRows.length > 0 &&
      resultsVirtualList.totalSize === 0 &&
      lastRestoredScrollBatchKeyRef.current !== targetKey
    ) {
      return;
    }
    restoringScrollRef.current = true;
    lastRestoredScrollBatchKeyRef.current = targetKey;
    el.scrollTop = savedScrollTop;
    const timer = window.setTimeout(() => {
      restoringScrollRef.current = false;
    }, 0);
    return () => {
      window.clearTimeout(timer);
      restoringScrollRef.current = false;
    };
  }, [isVisible, activeBatchResetKey, activeBatchViewKey, virtualResultRows.length, resultsVirtualList.totalSize]);

  const prevScrolledSelectedSceneIdRef = React.useRef<string | null>(null);
  React.useEffect(() => {
    if (!selectedSceneId) {
      prevScrolledSelectedSceneIdRef.current = null;
      return;
    }
    // Only follow selection into view when `selectedSceneId` actually changes
    // (or once a newly selected row becomes present after stack auto-expand).
    // Rebuilds of `sceneIdToVirtualIndex` from "Load more" pagination or group
    // visibility toggles must preserve the user's current scroll position.
    if (prevScrolledSelectedSceneIdRef.current === selectedSceneId) {
      return;
    }
    const virtualIdx = sceneIdToVirtualIndex.get(selectedSceneId);
    if (virtualIdx === undefined) {
      return;
    }
    prevScrolledSelectedSceneIdRef.current = selectedSceneId;
    resultsVirtualList.scrollToIndex(virtualIdx, { align: "auto" });
    const timer = setTimeout(() => {
      const escapedSceneId = window.CSS?.escape ? window.CSS.escape(selectedSceneId) : selectedSceneId.replaceAll('"', '\\"');
      const el = document.querySelector(`[data-scene-id="${escapedSceneId}"]`);
      if (el) {
        const container = resultsScrollRef.current;
        if (selectedSceneId === firstSceneId && container && container.scrollTop > 0) {
          container.scrollTop = 0;
        }
        if (container) {
          const cRect = container.getBoundingClientRect();
          const eRect = el.getBoundingClientRect();
          if (cRect.height > 0 && eRect.height > 0 && eRect.top >= cRect.top && eRect.bottom <= cRect.bottom) {
            return;
          }
        }
        const prefersReducedMotion =
          typeof window !== "undefined" &&
          typeof window.matchMedia === "function" &&
          window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        el.scrollIntoView({
          block: "nearest",
          behavior: prefersReducedMotion ? "auto" : "smooth",
        });
      }
    }, 50);
    return () => clearTimeout(timer);
  }, [selectedSceneId, firstSceneId, sceneIdToVirtualIndex, resultsVirtualList.scrollToIndex]);

  const prevResourceIdRef = React.useRef(activeResourceId);
  React.useEffect(() => {
    if (prevResourceIdRef.current !== activeResourceId) {
      prevResourceIdRef.current = activeResourceId;
      hoveredFromRowIdRef.current = null;
      sceneHoverStoreRef.current?.setHoveredSceneId(null);
    }
  }, [activeResourceId]);

  React.useEffect(() => {
    if (activeResourceId !== "auxiliary.xyz-tiles.v1") {
      setWaybackTimelineCtx(null);
    }
  }, [activeResourceId]);

  const {
    swipeLeftLayer,
    swipeRightLayer,
    swipePosition,
    setSwipePosition,
    clearSwipe,
  } = useSceneSwipeComparison({
    workingAoi,
    defaultBatchId: shownBatchId,
  });

  const waybackOnlyChangedActive = activeQuickFilter === "wayback:changed";

  const waybackTimelineItems = useMemo(() => {
    if (activeResourceId !== "auxiliary.xyz-tiles.v1" || !waybackTimelineCtx) {
      return [];
    }
    return buildWaybackTimelineItems({
      versions: waybackTimelineCtx.versions,
      scanResult: waybackTimelineCtx.scanResult,
      onlyChanged: waybackOnlyChangedActive,
      selectedReleaseNums: new Set(waybackTimelineCtx.selectedPeriods.map((p) => p.releaseNum)),
    });
  }, [activeResourceId, waybackTimelineCtx, waybackOnlyChangedActive]);

  const waybackChangedCount = useMemo(() => {
    if (!waybackTimelineCtx?.scanResult?.release_summaries) return 0;
    return waybackTimelineCtx.scanResult.release_summaries.filter((r) => r.has_local_change).length;
  }, [waybackTimelineCtx]);

  const handleToggleWaybackChangedFilter = useCallback(() => {
    setResultQuickFilter((prev) => (prev === "wayback:changed" ? "all" : "wayback:changed"));
  }, []);

  const renderTimelineBar = () =>
    activeResourceId === "auxiliary.xyz-tiles.v1" && waybackTimelineItems.length >= 2 ? (
      <MapTimelineBar
        waybackItems={waybackTimelineItems}
        activeWaybackId={waybackTimelineCtx?.activeVersionId ?? null}
        onSelectWaybackId={(releaseNum) => {
          waybackTimelineCtx?.onSelectVersionId(releaseNum);
          onSelectScene(`wayback::${releaseNum}`);
        }}
        onlyChanged={waybackOnlyChangedActive}
        changedCount={waybackChangedCount}
        onToggleOnlyChanged={handleToggleWaybackChangedFilter}
      />
    ) : null;

  const renderWorkbenchMap = () => (
    <WorkbenchMap
      isVisible={isVisible}
      declutter
      chrome="panel"
      resizeSuspended={resizeSuspended || Boolean(draggingSplitter)}
      disableSceneHoverCard
      fitScope="aoi"
      lockViewportOnSceneChange={true}
      popupTitleMode="display_name"
      hideDownloadEntry
      bbox={workingAoi}
      aoiBbox={workingAoi}
      aoiGeometry={workingGeometry}
      aoiName={aoiLabel}
      focusBoundsRequest={
        focusBoundsRequest && sceneFocusBoundsRequest
          ? focusBoundsRequest.nonce >= sceneFocusBoundsRequest.nonce
            ? focusBoundsRequest
            : sceneFocusBoundsRequest
          : (focusBoundsRequest ?? sceneFocusBoundsRequest)
      }
      adminPreviewGeometry={adminPreviewGeometry}
      geodataRasterOverlay={geodataRasterOverlay}
      xyzTileCoverageBbox={xyzTileCoverageBbox}
      swipeLeftLayer={swipeLeftLayer}
      swipeRightLayer={swipeRightLayer}
      swipePosition={swipePosition}
      onSwipePositionChange={setSwipePosition}
      onClearSwipe={clearSwipe}
      localPmTiles={localPmTiles}
      onLocalPmTilesChange={onLocalPmTilesChange}
      strictWorkspaceAoi={true}
      orbitLabels={{ ...ORBIT_LEGEND_LABELS_EN, heading: t("mapWorkbench.conditions.orbitDirection") }}
      scenes={activeMultiSourceBatch && !activeMultiSourceBatch.visible ? [] : mapVisibleScenes}
      multiSourceOverlayLayers={multiSourceOverlayLayers}
      multiSourceActiveLegend={multiSourceActiveLegend}
      selectedSceneId={
        selectedSceneId ? (identityIndex.toIdentity.get(selectedSceneId) ?? selectedSceneId) : null
      }
      hoveredSceneId={
        hoveredSceneId ? (identityIndex.toIdentity.get(hoveredSceneId) ?? hoveredSceneId) : null
      }
      hoverStore={sceneHoverStoreRef.current}
      preview={mapPreviewState}
      pinnedPreviews={mapPreviewEnabled ? pinnedPreviews : []}
      onPinnedPreviewError={handlePinnedPreviewError}
      previewTileLayer={activePreviewTileLayer}
      activePreviewProductKey={activePreviewKey}
      previewBbox={mapPreviewEnabled && hasMapPreviewAvailable ? selectedScenePreviewBbox : null}
      previewGeometry={
        mapPreviewEnabled && hasMapPreviewAvailable
          ? ((pinnedPreviews[pinnedPreviews.length - 1]?.footprintGeojson ?? selectedSceneObj?.footprint_geojson ?? null) as any)
          : null
      }
      stackScenesFor={visibleStackScenesFor}
      onSceneSelect={(s: unknown) =>
        handleSceneSelectFromMap(typeof s === "string" ? s : (s as { scene_id?: string })?.scene_id || null)
      }
      drawMode={drawMode}
      drawActive={drawActive}
      onDrawModeChange={onDrawModeChange}
      onDrawActiveChange={onDrawActiveChange}
      onClearLayers={onClearLayers}
      onRectDraw={onRectDraw}
      onPolygonDraw={onPolygonDraw}
      onPointDraw={onPointDraw}
      onVectorAoiImported={onImportVectorSuccess}
      layerKey={mapLayerKey}
      onLayerChange={onLayerChange}
      tiandituToken={tiandituToken}
      globeToggleEnabled
      globeMode={mapGlobeMode}
      onGlobeModeChange={onMapGlobeModeChange}
      terrainEnabled={mapTerrainEnabled}
      onTerrainEnabledChange={onMapTerrainEnabledChange}
      placeLabelMode={mapPlaceLabelMode}
      onPlaceLabelModeChange={onMapPlaceLabelModeChange}
      worldBoundaryEnabled={mapWorldBoundaryEnabled}
      onWorldBoundaryEnabledChange={onMapWorldBoundaryEnabledChange}
      onOpenTileDownloadWorkbench={onOpenTileDownloadWorkbench}
      insarMapBinding={insarMapBinding}
      cfGridInspectActive={cfGridInspectActive}
      cfGridPickingTransect={cfGridPickingTransect}
      onCfGridMapClick={onCfGridMapClick}
      cfGridTransectGeoJson={cfGridTransectGeoJson}
      layerManagerExtraHeaderActions={layerManagerExtraHeaderActions}
      extraMapOverlays={extraMapOverlays}
      extraFootprintLayers={syncedAgentLayers}
      onToggleAgentLayer={onToggleSyncedAgentLayer}
      onRemoveAgentLayer={onRemoveSyncedAgentLayer}
      onClearPinnedPreviews={clearPinnedPreviews}
      onRemovePinnedPreview={removePinnedPreview}
      onClearGeodataOverlay={onClearGeodataOverlay}
      mapWorkspaceId={mapWorkspaceId}
      topControls={
        <>
          {syncedAgentLayers.length > 0 && (
            <div
              data-testid="workbench-layer-provenance-bar"
              className="pointer-events-auto flex flex-wrap items-center justify-end gap-1.5 max-w-[26rem]"
            >
              {scenes.length > 0 && (
                <span
                  data-testid="workbench-manual-source-chip"
                  className="inline-flex h-7 items-center gap-1 rounded-full border border-sp-line bg-sp-surface/95 px-2.5 text-xs font-medium text-sp-text shadow-overlay"
                >
                  <span className="h-2 w-2 rounded-full bg-sp-accent-fill shrink-0" />
                  <span>{t("mapWorkbench.map.workbenchSearchSourceChip", { count: scenes.length })}</span>
                </span>
              )}
              {syncedAgentLayers.map((layer) => (
                <div
                  key={layer.id}
                  data-testid={`workbench-synced-layer-${layer.id}`}
                  className="inline-flex h-7 items-center gap-1 rounded-full border border-sp-line bg-sp-surface/95 pl-2.5 pr-1 text-xs text-sp-text shadow-overlay"
                >
                  <span className="h-2 w-2 rounded-full bg-[#8b5cf6] shrink-0" />
                  <span className="max-w-[11rem] truncate font-medium" title={`${layer.sessionTitle} · ${layer.sourceLabel}`}>
                    {t("mapWorkbench.map.syncedAgentLayerChip", { title: layer.sessionTitle, count: layer.scenes.length })}
                  </span>
                  <button
                    type="button"
                    data-testid={`btn-toggle-synced-layer-${layer.id}`}
                    aria-label={layer.visible ? t("mapWorkbench.map.hideSyncedLayer") : t("mapWorkbench.map.showSyncedLayer")}
                    title={layer.visible ? t("mapWorkbench.map.hideSyncedLayer") : t("mapWorkbench.map.showSyncedLayer")}
                    onClick={() => onToggleSyncedAgentLayer?.(layer.id)}
                    className="inline-flex h-5 w-5 items-center justify-center rounded-full text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    {layer.visible ? <Eye className="h-3 w-3" /> : <EyeOff className="h-3 w-3" />}
                  </button>
                  <button
                    type="button"
                    data-testid={`btn-remove-synced-layer-${layer.id}`}
                    aria-label={t("mapWorkbench.map.removeSyncedLayer")}
                    title={t("mapWorkbench.map.removeSyncedLayer")}
                    onClick={() => onRemoveSyncedAgentLayer?.(layer.id)}
                    className="inline-flex h-5 w-5 items-center justify-center rounded-full text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </div>
              ))}
            </div>
          )}
          {(hasMapPreviewAvailable || pinnedPreviewIds.size > 0) && (
            <button
              type="button"
              data-testid="btn-toggle-map-preview"
              onClick={() => setMapPreviewEnabled((prev) => !prev)}
              title={mapPreviewEnabled ? L.resultsExtra.hidePreviewTitle : L.resultsExtra.showPreviewTitle}
              className={cn(
                "pointer-events-auto h-7 px-2.5 rounded-full text-xs font-medium inline-flex items-center gap-1.5 shadow-overlay transition-colors cursor-pointer",
                mapPreviewEnabled
                  ? "bg-sp-accent-fill text-sp-accent-ink"
                  : "bg-sp-surface/90 text-sp-text-secondary hover:text-sp-text"
              )}
            >
              {mapPreviewEnabled ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
              <span>
                {(mapPreviewEnabled
                  ? L.resultsExtra.mapPreviewBadge
                  : L.resultsExtra.mapPreviewHiddenBadge
                ).replace("{count}", String(Math.max(pinnedPreviews.length, pinnedPreviewIds.size)))}
              </span>
            </button>
          )}
          {mapFootprintControls?.(handleSceneSelectFromMap, visibleStackScenesFor)}
        </>
      }
    />
  );

  return (
    <div
      ref={(node) => {
        containerRef.current = node;
        onContainerRef?.(node);
      }}
      data-testid="manual-workbench"
      data-search-collapsed={columnLayout.collapsed.search}
      data-map-collapsed={columnLayout.collapsed.map}
      data-results-collapsed={columnLayout.collapsed.results}
      className="relative flex h-full w-full overflow-hidden bg-sp-canvas"
      style={{ width: layoutWidth }}
      onTransitionEnd={(event) => {
        if (event.propertyName === "width") notifyMapResizeSettled();
      }}
    >
      {/* 1. 检索栏（左）：默认 320px，可收起为 36px 竖条 */}
      <ManualConditionsPanel
        hideMultiProviderSelector={hideMultiProviderSelector}
        collapsed={columnLayout.collapsed.search}
        onCollapsedChange={(collapsed) => collapsed ? collapseColumn("search") : expandColumn("search")}
        expandedColumnCount={expandedColumnCount}
        width={columnLayout.widths.search}
        widthTransition={!draggingSplitter}
        conditionsChanged={conditionsChanged}
        scientificMode={scientificMode}
        onScientificModeChange={onScientificModeChange}
        onResetParams={onResetParams}
        availableSources={availableSources}
        activeResourceId={activeResourceId}
        onSelectSource={onSelectSource}
        onOpenCatalog={
          onOpenCatalog ??
          ((opts) => {
            setCatalogGeeOnly(Boolean(opts?.geeOnly) || scientificMode === "gee");
            setCatalogOpen(true);
          })
        }
        platforms={platforms}
        onPlatformsChange={onPlatformsChange}
        productType={productType}
        onProductTypeChange={onProductTypeChange}
        polarizations={polarizations}
        onPolarizationsChange={onPolarizationsChange}
        beamModes={beamModes}
        onBeamModesChange={onBeamModesChange}
        lookDirection={lookDirection}
        onLookDirectionChange={onLookDirectionChange}
        opticalDraft={opticalDraft}
        onOpticalDraftChange={onOpticalDraftChange}
        workingAoi={workingAoi}
        workingGeometry={workingGeometry}
        aoiLabel={aoiLabel}
        onReplaceAoi={onReplaceAoi}
        onPreviewAdminGeometry={setAdminPreviewGeometry}
        onImportVectorSuccess={onImportVectorSuccess}
        aoiErrorResetRevision={aoiErrorResetRevision}
        startDate={startDate}
        endDate={endDate}
        onStartDateChange={onStartDateChange}
        onEndDateChange={onEndDateChange}
        orbitDirection={orbitDirection}
        onOrbitDirectionChange={onOrbitDirectionChange}
        relativeOrbit={relativeOrbit}
        onRelativeOrbitChange={onRelativeOrbitChange}
        path={path}
        onPathChange={onPathChange}
        frame={frame}
        onFrameChange={onFrameChange}
        searching={searching}
        searchError={searchError}
        onTriggerSearch={handleWrappedTriggerSearch}
        onSwitchChannelToSystemProxyAndRetry={
          canSwitchToSystemProxyAndRetry
            ? () => void switchToSystemProxyAndRetry(handleWrappedTriggerSearch)
            : undefined
        }
        switchingChannelProxy={switchingSearchProxy}
        onCancelSearch={onCancelSearch}
        cancellingSearch={cancellingSearch}
        activeSourceView={activeSourceView}
        demSource={demSource}
        onDemSourceChange={onDemSourceChange}
        autoConvertEllipsoid={autoConvertEllipsoid}
        onToggleAutoConvertEllipsoid={onToggleAutoConvertEllipsoid}
        exportSarscape={exportSarscape}
        onToggleExportSarscape={onToggleExportSarscape}
        orbitSourceType={orbitSourceType}
        onOrbitSourceTypeChange={onOrbitSourceTypeChange}
        tiandituToken={tiandituToken}
        localSlcPath={localSlcPath}
        onChangeLocalSlcPath={onChangeLocalSlcPath}
        onPickLocalSlcPath={onPickLocalSlcPath}
        localDemPath={localDemPath}
        onChangeLocalDemPath={onChangeLocalDemPath}
        onPickLocalDemPath={onPickLocalDemPath}
        inlineToolResult={
          !columnLayout.collapsed.results &&
          inlineToolResult &&
          taskOutcomeNotice &&
          inlineToolResult.message.trim() === taskOutcomeNotice.text.trim()
            ? null
            : inlineToolResult
        }
        onDismissToolResult={onDismissToolResult}
        onSyncGeeResults={handleSyncedGeeResults}
        onSyncWaybackResults={handleSyncedWaybackResults}
        onPreviewWaybackOverlay={onPreviewWaybackOverlay}
        onRequireRuntimeComponents={onRequireRuntimeComponents}
        onWaybackTimelineChange={setWaybackTimelineCtx}
        waybackPreviewActive={waybackPreviewActive}
        onWaybackPreviewActiveChange={onWaybackPreviewActiveChange}
        gacosSentinel1ImportInfo={gacosSentinel1ImportInfo}
        onImportGacosFromSentinel1={onImportGacosFromSentinel1}
      />

      {/* 2. 地图列（中）：依托 resolveManualColumnLayout 保持常驻停靠至 920px 最小窗口，杜绝窄屏白屏 */}
      {renderSplitter("search-map")}
      {shouldMountDockedMap(columnLayout.collapsed.map) && (
        <section
          aria-label={t("mapWorkbench.map.title")}
          data-column="map"
          data-collapsed="false"
          className="relative min-w-0 flex-1 h-full flex flex-col overflow-visible bg-sp-canvas z-10"
        >
          {!panelTogglesInTitlebar && (
            <div
              data-testid="manual-workbench-panel-toggles"
              className="flex h-8 shrink-0 items-center justify-between border-b border-sp-line/70 bg-sp-canvas px-2.5"
            >
              <button
                type="button"
                data-testid="workbench-toggle-left-panel-btn"
                onClick={stableToggleSearch}
                aria-expanded={!columnLayout.collapsed.search}
                aria-pressed={!columnLayout.collapsed.search}
                aria-label={
                  columnLayout.collapsed.search
                    ? t("mapWorkbench.panelToggles.showLeftPanel")
                    : t("mapWorkbench.panelToggles.hideLeftPanel")
                }
                title={`${
                  columnLayout.collapsed.search
                    ? t("mapWorkbench.panelToggles.showLeftPanel")
                    : t("mapWorkbench.panelToggles.hideLeftPanel")
                } (${modShortcut("[")})`}
                className={cn(
                  "flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] transition-colors motion-reduce:transition-none cursor-pointer",
                  !columnLayout.collapsed.search
                    ? "bg-black/[0.075] text-[#18181b] dark:bg-white/[0.10] dark:text-white"
                    : "text-[#52525b] hover:bg-black/[0.05] hover:text-[#18181b] dark:text-[#a1a1aa] dark:hover:bg-white/[0.07] dark:hover:text-white",
                )}
              >
                <PanelLeft className="h-[15px] w-[15px] stroke-[1.75]" />
              </button>
              <button
                type="button"
                data-testid="workbench-toggle-right-panel-btn"
                onClick={stableToggleResults}
                aria-expanded={!columnLayout.collapsed.results}
                aria-pressed={!columnLayout.collapsed.results}
                aria-label={
                  columnLayout.collapsed.results
                    ? t("mapWorkbench.panelToggles.showRightPanel")
                    : t("mapWorkbench.panelToggles.hideRightPanel")
                }
                title={
                  columnLayout.collapsed.results && rightBadgeCount > 0
                    ? `${t("mapWorkbench.panelToggles.showRightPanel")} (${rightBadgeCount}) (${modShortcut("]")})`
                    : `${
                        columnLayout.collapsed.results
                          ? t("mapWorkbench.panelToggles.showRightPanel")
                          : t("mapWorkbench.panelToggles.hideRightPanel")
                      } (${modShortcut("]")})`
                }
                className={cn(
                  "relative flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] transition-colors motion-reduce:transition-none cursor-pointer",
                  !columnLayout.collapsed.results
                    ? "bg-black/[0.075] text-[#18181b] dark:bg-white/[0.10] dark:text-white"
                    : "text-[#52525b] hover:bg-black/[0.05] hover:text-[#18181b] dark:text-[#a1a1aa] dark:hover:bg-white/[0.07] dark:hover:text-white",
                )}
              >
                <PanelRight className="h-[15px] w-[15px] stroke-[1.75]" />
                {columnLayout.collapsed.results && rightBadgeCount > 0 && (
                  <span
                    data-testid="workbench-right-panel-badge"
                    className="pointer-events-none absolute -top-1 -right-1.5 min-w-[16px] h-[16px] px-1 rounded-full bg-[#18181b] text-white dark:bg-white dark:text-[#18181b] font-mono text-xs font-semibold leading-[16px] text-center tabular-nums shadow-xs"
                  >
                    {rightBadgeCount > 99 ? "99+" : rightBadgeCount}
                  </span>
                )}
              </button>
            </div>
          )}

          <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
            <div className="flex-1 min-h-0 relative overflow-hidden">
              {renderWorkbenchMap()}
            </div>
            {renderTimelineBar()}
            {mapBottomDock && (
              <div
                data-testid="map-bottom-dock"
                className="shrink-0 w-full border-t border-sp-line bg-sp-surface overflow-hidden"
              >
                {mapBottomDock}
              </div>
            )}
          </div>
        </section>
      )}
      {renderSplitter("map-results")}

      {/* 4. 地图覆盖层（窄屏浮层模式） */}
      {panelMode === "overlay" && (
        <div
          role="dialog"
          aria-label={t("mapWorkbench.map.title")}
          className="absolute right-0 top-0 bottom-0 z-30 flex flex-col w-[min(420px,calc(100%-52px))] h-full bg-sp-surface shadow-modal border-l border-sp-line"
        >
          <button
            type="button"
            onClick={() => {
              setOverlayOpen(false);
              mapButtonRef.current?.focus();
            }}
            aria-label={t("mapWorkbench.map.close")}
            title={t("mapWorkbench.map.close")}
            className="absolute top-3 right-3 z-[820] w-8 h-8 rounded-full bg-sp-surface/90 hover:bg-sp-surface border border-sp-line shadow-card flex items-center justify-center text-sp-text-secondary hover:text-sp-text cursor-pointer transition-colors"
          >
            <X className="w-4 h-4" />
          </button>

          <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
            <div
              className="flex-1 min-h-0 relative overflow-hidden"
              style={{ "--eo-map-overlay-safe-top": "44px" } as React.CSSProperties}
            >
              {renderWorkbenchMap()}
            </div>
            {renderTimelineBar()}
            {mapBottomDock && (
              <div
                data-testid="map-bottom-dock"
                className="shrink-0 w-full border-t border-sp-line bg-sp-surface overflow-hidden"
              >
                {mapBottomDock}
              </div>
            )}
          </div>
        </div>
      )}

      {/* 3. 结果列（右） */}
      {!columnLayout.collapsed.results && (
      <section
        aria-label={t("mapWorkbench.results.title")}
        data-column="results"
        data-collapsed="false"
        className={cn(
          "min-w-0 shrink-0 h-full flex flex-col bg-sp-canvas overflow-hidden min-h-0",
          !draggingSplitter && "transition-[width] duration-[300ms] ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none",
        )}
        style={{ width: columnLayout.widths.results }}
      >
        {/* 多数据源胶囊切换栏（仅在 >= 2 个批次共存时呈现；单源保持零额外噪音） */}
        {hasMultiSourceBatches && (
          <div
            data-testid="workbench-multi-source-bar"
            role="tablist"
            aria-label={t("mapWorkbench.map.multiSourceBarAria")}
            className="shrink-0 flex flex-wrap items-center gap-1.5 px-2.5 xl:px-3.5 py-1.5 border-b border-sp-line bg-sp-surface select-none"
          >
            {multiSourceBatches.map((batch) => {
              const isActive = activeMultiSourceBatch?.batchId === batch.batchId;
              const displayCount = Math.max(batch.totalCount, batch.scenes.length);
              return (
                <div
                  key={batch.batchId}
                  data-testid={`workbench-multi-source-capsule-${batch.batchId}`}
                  data-active={isActive ? "true" : "false"}
                  className={cn(
                    "inline-flex min-w-0 max-w-full shrink-0 items-center gap-1 rounded-full border px-2 py-1 text-xs transition-colors",
                    isActive
                      ? "border-sp-text/30 bg-sp-selected text-sp-text font-semibold shadow-2xs"
                      : "border-sp-line bg-sp-surface-muted text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                    !batch.visible && "opacity-65",
                  )}
                >
                  <button
                    type="button"
                    role="tab"
                    data-testid={`btn-select-multi-source-${batch.batchId}`}
                    aria-selected={isActive}
                    title={batch.sourceLabel}
                    onClick={() => onSelectMultiSourceBatch?.(batch.batchId)}
                    className="inline-flex min-w-0 items-center gap-1.5 cursor-pointer whitespace-nowrap"
                  >
                    <span
                      data-testid={`multi-source-dot-${batch.batchId}`}
                      data-indicator-kind={isActive ? "active-solid" : "overlay-dashed"}
                      className={cn(
                        "shrink-0",
                        isActive
                          ? "h-2 w-2 rounded-full bg-sp-text"
                          : "w-3 h-0 border-t-[2px] border-dashed",
                      )}
                      style={isActive ? undefined : { borderColor: batch.color }}
                      aria-hidden="true"
                    />
                    <span className="max-w-[10.5rem] truncate" title={batch.sourceLabel}>
                      {batch.sourceLabel}
                    </span>
                    <span className="shrink-0 font-mono text-xs tabular-nums opacity-80">
                      · {displayCount}
                    </span>
                  </button>
                  <button
                    type="button"
                    data-testid={`btn-toggle-multi-source-eye-${batch.batchId}`}
                    aria-pressed={!batch.visible}
                    aria-label={
                      batch.visible
                        ? t("mapWorkbench.map.hideSourceOnMap")
                        : t("mapWorkbench.map.showSourceOnMap")
                    }
                    title={
                      batch.visible
                        ? t("mapWorkbench.map.hideSourceOnMap")
                        : t("mapWorkbench.map.showSourceOnMap")
                    }
                    onClick={(e) => {
                      e.stopPropagation();
                      onToggleMultiSourceBatchVisibility?.(batch.batchId);
                    }}
                    className={cn(
                      "inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full cursor-pointer transition-colors",
                      batch.visible
                        ? "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                        : "text-sp-text-muted hover:bg-sp-hover hover:text-sp-text",
                    )}
                  >
                    {batch.visible ? (
                      <Eye className="h-3 w-3 shrink-0" />
                    ) : (
                      <EyeOff className="h-3 w-3 shrink-0" />
                    )}
                  </button>
                  {onRemoveMultiSourceBatch && (
                    <button
                      type="button"
                      data-testid={`btn-remove-multi-source-${batch.batchId}`}
                      aria-label={t("mapWorkbench.map.removeSourceFromWorkbench")}
                      title={t("mapWorkbench.map.removeSourceFromWorkbench")}
                      onClick={(e) => {
                        e.stopPropagation();
                        onRemoveMultiSourceBatch(batch.batchId);
                      }}
                      className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
                    >
                      <X className="h-3 w-3 shrink-0" />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}

        {/* 顶部统计与操作条 (.sumbar — 固定两行稳定高度，避免勾选首景时 1 行跳 2 行的垂直 CLS) */}
        <div
          data-testid="workbench-sumbar"
          className="shrink-0 flex flex-col gap-1.5 px-2.5 xl:px-3.5 py-2 border-b border-sp-line bg-sp-surface min-w-0"
        >
          <div className="flex items-center justify-between gap-2 min-h-[28px] min-w-0">
          <div className="flex items-center gap-x-2 min-w-0 flex-1 overflow-hidden">
            {activeResourceId === "atmospheric.gacos.ztd.v1" ? (
              <span className="text-[13px] font-semibold text-sp-text tracking-tight whitespace-nowrap shrink-0">
                {L.gacos.batchPreviewHeading}
              </span>
            ) : (
              <>
            <span data-testid="result-displayed-total-count" className="text-[13px] font-semibold text-sp-text tabular-nums tracking-tight whitespace-nowrap shrink-0">
              {counts.headline > 0
                ? t("mapWorkbench.results.displayedOfTotalScenes", {
                    displayed: scenes.length,
                    total: counts.headline,
                  })
                : t("mapWorkbench.results.sceneCount", { total: 0 })}
            </span>
            {counts.loaded && (
              <span data-testid="result-loaded-count" className="text-xs text-sp-text-muted tabular-nums whitespace-nowrap shrink-0">
                {counts.loaded.total === null
                  ? t("mapWorkbench.results.loadedSoFar", { loaded: counts.loaded.loaded })
                  : t("mapWorkbench.results.loadedOfTotal", { loaded: counts.loaded.loaded, total: counts.loaded.total })}
              </span>
            )}
            {possiblyIncomplete && (
              <span data-testid="result-possibly-incomplete" className="text-xs font-medium text-sp-warning-text tabular-nums whitespace-nowrap shrink-0">
                {possiblyIncompleteLabel(totalCount)}
              </span>
            )}
            <span className="text-xs text-sp-text-secondary tabular-nums whitespace-nowrap shrink-0">
              {summary.summaryText}
            </span>
            {onClearChecked && (
              <button
                type="button"
                onClick={onClearChecked}
                disabled={!(checkedSceneIds.size > 0 || allMatchingSelected)}
                aria-hidden={!(checkedSceneIds.size > 0 || allMatchingSelected) || undefined}
                tabIndex={checkedSceneIds.size > 0 || allMatchingSelected ? 0 : -1}
                className={cn(
                  "text-xs text-sp-text-secondary hover:text-sp-text hover:underline whitespace-nowrap shrink-0 cursor-pointer transition-opacity duration-fast",
                  !(checkedSceneIds.size > 0 || allMatchingSelected) &&
                    "opacity-0 pointer-events-none select-none",
                )}
              >
                {t("mapWorkbench.results.clearChecked")}
              </button>
            )}
              </>
            )}
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {activeResourceId !== "atmospheric.gacos.ztd.v1" && onClearResults && scenes.length > 0 && !isSearching && (
              <button
                type="button"
                data-testid="manual-clear-results-btn"
                onClick={onClearResults}
                aria-label={L.resultsExtra.clearResultsAria}
                className="text-xs text-sp-text-muted hover:text-sp-danger-text hover:underline whitespace-nowrap shrink-0 cursor-pointer px-1"
              >
                {L.resultsExtra.clearBtn}
              </button>
            )}
            <button
              type="button"
              onClick={() => collapseColumn("results")}
              disabled={expandedColumnCount === 1}
              aria-label={t("mapWorkbench.results.collapse")}
              title={expandedColumnCount === 1 ? t("mapWorkbench.conditions.keepOneColumn") : t("mapWorkbench.results.collapse")}
              className="w-7 h-7 rounded-sp-sm flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <PanelRightClose className="h-[14px] w-[14px] stroke-[1.75]" />
            </button>
            {showMapButton(panelMode) && (
              <button
                ref={mapButtonRef}
                type="button"
                onClick={() => {
                  if (panelMode === "collapsed") {
                    expandColumn("map");
                  } else if (panelMode === "hidden") {
                    setOverlayOpen(true);
                  } else {
                    collapseColumn("map");
                  }
                }}
                aria-label={t("mapWorkbench.map.title")}
                title={t("mapWorkbench.map.title")}
                className="h-7 px-2.5 rounded-sp-sm bg-sp-surface text-sp-text text-xs font-semibold border border-sp-line hover:bg-sp-hover shadow-card inline-flex items-center gap-1.5 transition-colors cursor-pointer shrink-0 whitespace-nowrap"
              >
                <MapIcon className="w-3.5 h-3.5 text-sp-text-secondary shrink-0" />
                <span>{t("mapWorkbench.map.title")}</span>
              </button>
            )}
          </div>
          </div>

          {scenes.length > 0 && ( (isNisarSource && onOpenNisarSubsetWorkspace) ||
            ((activeSourceFamily === "optical" || scientificMode === "optical") &&
              canBatchOpticalAoiClip &&
              onOpenBatchOpticalAoiClip) ||
            onSendToAgent ||
            activeResourceId !== "atmospheric.gacos.ztd.v1" ) && (
          <div className="flex flex-wrap items-center justify-end gap-1.5 min-h-[32px]">
            {isNisarSource && onOpenNisarSubsetWorkspace && (
              <button
                type="button"
                data-testid="btn-nisar-subset-download"
                onClick={onOpenNisarSubsetWorkspace}
                disabled={summary.count === 0 || nisarSubsetBusy || Boolean(nisarSubsetDisabledReason)}
                title={
                  nisarSubsetDisabledReason
                    || (summary.count > 0
                      ? L.sar.subsetTooltipReady
                      : L.sar.subsetTooltipEmpty)
                }
                className="h-8 justify-center px-2.5 xl:min-w-[116px] xl:px-3 rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text text-xs font-semibold hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed shadow-card inline-flex items-center gap-1 transition-colors cursor-pointer shrink-0 whitespace-nowrap outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
              >
                {showNisarSubsetSpinner ? (
                  <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin text-sp-text-secondary" />
                ) : (
                  <Scissors className="-rotate-45 w-3.5 h-3.5 shrink-0 text-sp-text-secondary" />
                )}
                <span>{L.sar.subsetBtnLabel}</span>
              </button>
            )}
            {(activeSourceFamily === "optical" || scientificMode === "optical") &&
              canBatchOpticalAoiClip &&
              onOpenBatchOpticalAoiClip && (
                <button
                  type="button"
                  data-testid="btn-optical-aoi-clip-batch"
                  onClick={onOpenBatchOpticalAoiClip}
                  disabled={Boolean(opticalAoiClipDisabledReason)}
                  title={
                    opticalAoiClipDisabledReason
                    || t("panels.opticalAoiClip.actionBatchTitle")
                  }
                  className="h-8 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text text-xs font-semibold hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed shadow-card inline-flex items-center gap-1 transition-colors cursor-pointer shrink-0 whitespace-nowrap"
                >
                  <Scissors className="-rotate-45 w-3.5 h-3.5 text-sp-text-secondary shrink-0" />
                  <span>{t("panels.opticalAoiClip.actionBatch")}</span>
                </button>
              )}
            {isSentinel1 && onOpenHyp3Processing && (
              <button
                type="button"
                data-testid="btn-hyp3-cloud-processing"
                onClick={onOpenHyp3Processing}
                disabled={summary.count === 0 || Boolean(hyp3DisabledReason)}
                title={
                  summary.count === 0
                    ? t("panels.hyp3.actionBtnNeedSelection")
                    : hyp3DisabledReason || t("panels.hyp3.actionBtnTitle")
                }
                className="h-8 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text text-xs font-semibold hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed shadow-card inline-flex items-center gap-1 transition-colors cursor-pointer shrink-0 whitespace-nowrap"
              >
                <Cloud className="w-3.5 h-3.5 text-sp-accent shrink-0" />
                <span>{t("panels.hyp3.actionBtn")}</span>
              </button>
            )}
            {onSendToAgent && (
              <button
                type="button"
                data-testid="btn-send-workbench-to-agent"
                onClick={onSendToAgent}
                disabled={scenes.length === 0}
                title={
                  scenes.length === 0
                    ? t("mapWorkbench.results.askAgentEmptyTitle")
                    : summary.count > 0
                      ? t("mapWorkbench.results.askAgentTitleSelected", {
                          total: counts.headline || scenes.length,
                          selected: summary.count,
                        })
                      : t("mapWorkbench.results.askAgentTitle", {
                          total: counts.headline || scenes.length,
                        })
                }
                className="h-8 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text text-xs font-semibold hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed shadow-card inline-flex items-center gap-1.5 transition-colors cursor-pointer shrink-0 whitespace-nowrap"
              >
                <MessageSquarePlus className="w-3.5 h-3.5 text-sp-accent shrink-0" />
                {summary.count > 0 ? (
                  <span className="tabular-nums">
                    {t("mapWorkbench.results.askAgentWithSelected", {
                      selected: summary.count,
                    })}
                  </span>
                ) : (
                  <span>{t("mapWorkbench.results.askAgent")}</span>
                )}
              </button>
            )}
            {activeResourceId !== "atmospheric.gacos.ztd.v1" && (
            <button
              type="button"
              onClick={onDownloadChecked}
              aria-busy={Boolean(downloadBusy || batchCreating)}
              disabled={summary.count === 0 || downloadBusy || batchCreating || Boolean(downloadDisabledReason) || isSearchOnly}
              title={
                isSearchOnly
                  ? t("mapWorkbench.results.searchOnly")
                  : downloadDisabledReason ||
                    (batchCreating
                      ? t("mapWorkbench.results.confirmingAccount")
                      : summary.count > 0
                      ? t("mapWorkbench.results.addCheckedTitle")
                      : t("mapWorkbench.results.selectScenesTitle"))
              }
              className="eo-tactile-primary h-8 min-w-[116px] justify-center px-2.5 xl:px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-xs font-semibold hover:opacity-90 disabled:opacity-50 disabled:cursor-not-allowed shadow-card inline-flex items-center gap-1 transition-opacity cursor-pointer shrink-0 whitespace-nowrap"
            >
              {showBatchCreatingSpinner ? (
                <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin text-sp-accent-ink" />
              ) : (
                <Download className="w-3.5 h-3.5 shrink-0" />
              )}
              <StableButtonLabel
                active={Boolean(batchCreating)}
                activeLabel={t("mapWorkbench.results.confirmingAccount")}
                idleLabel={
                  isNisarSource
                    ? L.sar.completeDownloadBtn
                    : t("mapWorkbench.results.addToQueue")
                }
              />
            </button>
            )}
          </div>
          )}
        </div>

        {counts.overCeiling && (
          <>
            <div
              data-testid="result-over-ceiling"
              className="shrink-0 flex items-center gap-1.5 px-4 py-2 text-xs bg-sp-warning-bg text-sp-warning-text"
            >
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-sp-status-warning" />
              <span>{t("mapWorkbench.results.overCeiling", { total: counts.overCeiling.total, limit: counts.overCeiling.limit })}</span>
            </div>
            {activeSourceFamily === "sar" && isSentinel1 && (
              <div
                data-testid="sar-over-ceiling-sort-note"
                className="shrink-0 flex items-center gap-1.5 px-4 pb-2 pt-0 text-xs bg-sp-warning-bg text-sp-warning-text"
              >
                <Info className="h-3.5 w-3.5 shrink-0 text-sp-status-warning" />
                <span>{t("mapWorkbench.results.overCeilingNewestOrderNote")}</span>
              </div>
            )}
          </>
        )}

        {!counts.overCeiling && activeSourceFamily === "optical" && counts.headline >= 2000 && !isSearching && (
          <div
            data-testid="result-optical-cap-notice"
            className="shrink-0 flex items-center gap-1.5 px-3.5 py-1.5 text-xs bg-sp-surface-muted text-sp-text-secondary border-b border-sp-line"
          >
            <Info className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
            <span>{L.sar.capTruncatedNotice}</span>
          </div>
        )}

        {/* 排序表头 (.sorthead) */}
        {activeResourceId !== "atmospheric.gacos.ztd.v1" &&
          scenes.length > 0 && (
        <div className="min-h-9 py-1 shrink-0 flex flex-wrap items-center gap-1 px-2.5 xl:px-3 bg-sp-surface-muted border-b border-sp-line text-xs text-sp-text-secondary">
          {/* 三态全选复选框 */}
          <button
            type="button"
            onClick={() => {
              if (activeQuickFilter === "all") {
                onToggleCheckAll();
                return;
              }
              if (onToggleSelectCurrentPage) {
                onToggleSelectCurrentPage(selectable);
              } else {
                const shouldSelect = checkState !== "all";
                for (const id of selectable) {
                  const checked = isRowCheckedInScope(id, rowStates?.get(id), checkedSceneIds, allMatchState);
                  if (shouldSelect !== checked) {
                    onToggleCheckScene(id);
                  }
                }
              }
            }}
            aria-checked={checkState === "some" ? "mixed" : checkState === "all" ? "true" : "false"}
            aria-label={t("mapWorkbench.results.selectAllLoaded")}
            aria-description={t("mapWorkbench.results.selectAllLoadedDescription")}
            title={t("mapWorkbench.results.selectAllLoadedTitle")}
            className={cn(
              "w-5 h-5 rounded-sp-sm flex items-center justify-center transition-colors duration-fast ease-sp shrink-0 cursor-pointer",
              checkState !== "none"
                ? "bg-sp-accent-strong text-sp-accent-ink"
                : "bg-sp-surface text-transparent ring-1 ring-sp-line hover:ring-sp-accent"
            )}
          >
            {checkState === "all" && <Check className="w-3.5 h-3.5 stroke-[2.5]" />}
            {checkState === "some" && <Minus className="w-3.5 h-3.5 stroke-[2.5]" />}
          </button>

          {/* #22 B slice 5 (Owner 11-03, option A): arrived rows can be
              checked one by one; select-all over every match waits for the
              batch to finish loading. */}
          {(() => {
            const showSelectAllMatching = Boolean(
              activeQuickFilter === "all" &&
              selectAllMatchingAvailable(batchDelivery) &&
              !possiblyIncomplete &&
              (counts.headline >= 250 || Boolean(allMatchingSelected)) &&
              !counts.overCeiling &&
              onToggleSelectAllMatching
            );
            const allResultsLoaded = !hasMoreResults && scenes.length >= counts.headline;
            const showSelectCurrentPage = sortedScenes.length > 0 && !(showSelectAllMatching && allResultsLoaded);
            return (
              <>
                {showSelectCurrentPage && (
                  <button
                    type="button"
                    data-testid="select-current-page"
                    disabled={pageSelectable.length === 0}
                    aria-pressed={pageCheckState === "all"}
                    title={t("mapWorkbench.results.selectCurrentPageTitle")}
                    onClick={() => {
                      if (onToggleSelectCurrentPage) {
                        onToggleSelectCurrentPage(pageSelectable);
                      } else {
                        const shouldSelect = pageCheckState !== "all";
                        for (const id of pageSelectable) {
                          const checked = isRowCheckedInScope(id, rowStates?.get(id), checkedSceneIds, allMatchState);
                          if (shouldSelect !== checked) {
                            onToggleCheckScene(id);
                          }
                        }
                      }
                    }}
                    className={cn(
                      "h-6 px-1.5 rounded-sp-sm text-xs whitespace-nowrap transition-colors duration-fast ease-sp shrink-0 cursor-pointer disabled:cursor-not-allowed disabled:opacity-50 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      pageCheckState === "all"
                        ? "bg-sp-selected text-sp-text font-medium ring-1 ring-sp-line"
                        : "text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface",
                    )}
                  >
                    {pageCheckState === "all"
                      ? t("mapWorkbench.results.unselectCurrentPage")
                      : t("mapWorkbench.results.selectCurrentPage")}
                  </button>
                )}
                {!selectAllMatchingAvailable(batchDelivery) && counts.headline >= 250 && (
                  <span title={t("mapWorkbench.results.selectAllMatchingWaiting")} className="shrink-0">
                    <button
                      type="button"
                      disabled
                      aria-description={t("mapWorkbench.results.selectAllMatchingWaiting")}
                      className="h-6 px-1.5 rounded-sp-sm text-xs whitespace-nowrap text-sp-text-muted disabled:cursor-not-allowed disabled:opacity-60"
                    >
                      {t("mapWorkbench.results.selectAllMatching")}
                    </button>
                  </span>
                )}
                {showSelectAllMatching && (
                  <button
                    type="button"
                    data-testid="select-all-matching"
                    aria-pressed={Boolean(allMatchingSelected)}
                    title={t("mapWorkbench.results.selectAllMatching")}
                    onClick={onToggleSelectAllMatching}
                    className={cn(
                      "h-6 px-1.5 rounded-sp-sm text-xs whitespace-nowrap transition-colors duration-fast ease-sp shrink-0 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      allMatchingSelected
                        ? "bg-sp-selected text-sp-text font-semibold ring-1 ring-sp-text/25"
                        : "text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface ring-1 ring-sp-line",
                    )}
                  >
                    {t("mapWorkbench.results.selectAllMatching")}
                  </button>
                )}
              </>
            );
          })()}

          <SceneSortButtons
            availableSortKeys={availableSortKeys}
            effectiveSort={effectiveSort}
            onChangeSort={setSortState}
            showLabel
          />

          <span
            className={cn(
              "ml-auto text-xs text-sp-text-secondary whitespace-nowrap",
              columnLayout.widths.results < 380 && "hidden"
            )}
          >
            {t("mapWorkbench.results.taskStatus")}
          </span>
        </div>
        )}

        {/* Row 2: 左侧数据源自适应快速筛选 + 右侧常驻固定分组坞（平铺 / 同幅 / 同轨 + 折叠按钮，零位移） */}
        {activeResourceId !== "atmospheric.gacos.ztd.v1" &&
          scenes.length > 0 &&
          (quickFilters.length > 0 || supportsStackGrouping) && (
          <div
            data-testid="result-quick-filter-bar"
            role="group"
            aria-label={t("mapWorkbench.results.quickFilterAria")}
            className="shrink-0 flex flex-wrap items-center gap-1 px-2.5 xl:px-3 py-1.5 bg-sp-surface-muted border-b border-sp-line text-xs select-none"
          >
            {quickFilters.length > 0 && (
              <div className="flex flex-wrap items-center gap-1 min-w-0">
                <button
                  type="button"
                  data-testid="result-quick-filter-all"
                  aria-pressed={activeQuickFilter === "all"}
                  onClick={() => setResultQuickFilter("all")}
                  className={cn(
                    "h-6 px-2 inline-flex items-center gap-1 rounded-sp-sm text-xs whitespace-nowrap transition-colors duration-fast ease-sp cursor-pointer border outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    activeQuickFilter === "all"
                      ? "bg-sp-selected text-sp-text font-medium border-sp-text/25"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text hover:bg-sp-card"
                  )}
                >
                  <span
                    className="eo-bold-reserve"
                    data-label={t("mapWorkbench.results.quickFilterAll")}
                  >
                    <span>{t("mapWorkbench.results.quickFilterAll")}</span>
                  </span>
                  <span className="font-mono text-xs tabular-nums text-sp-text-muted">{scenes.length}</span>
                </button>
                {quickFilters.map((f) => {
                  const selected = activeQuickFilter === f.id;
                  return (
                    <button
                      key={f.id}
                      type="button"
                      data-testid={`result-quick-filter-${f.id}`}
                      aria-pressed={selected}
                      onClick={() => setResultQuickFilter((prev) => (prev === f.id ? "all" : f.id))}
                      className={cn(
                        "h-6 px-2 inline-flex items-center gap-1 rounded-sp-sm text-xs whitespace-nowrap transition-colors duration-fast ease-sp cursor-pointer border outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                        selected
                          ? "bg-sp-selected text-sp-text font-medium border-sp-text/25"
                          : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text hover:bg-sp-card"
                      )}
                    >
                      <span className="eo-bold-reserve" data-label={f.label}>
                        <span>{f.label}</span>
                      </span>
                      <span className="font-mono text-xs tabular-nums text-sp-text-muted">{f.count}</span>
                    </button>
                  );
                })}
              </div>
            )}
            {supportsStackGrouping && (
              <SceneGroupingDock
                effectiveGroupingMode={effectiveGroupingMode}
                supportsTrackGrouping={supportsTrackGrouping}
                onChangeMode={setGroupingMode}
                canToggleAll={canToggleAllStacks}
                allCollapsed={allSarStacksCollapsed}
                onToggleAll={() => handleToggleAllStacks()}
                toggleAllTitle={toggleAllStacksTitle}
              />
            )}
          </div>
        )}

        {/* 大陆级 SWOT Pass 范围默认隐藏提示条 */}
        {(() => {
          const selectedRowObj = selectedSceneId
            ? scenes.find((s) => s.scene_id === selectedSceneId) ?? null
            : null;
          if (selectedRowObj && isContinentalPassSpan(selectedRowObj)) {
            return (
              <div
                data-testid="swot-continental-pass-selected-hint"
                role="note"
                className="shrink-0 flex items-center gap-1.5 px-3 py-1.5 bg-sp-warning-bg/70 border-b border-sp-line text-xs text-sp-warning-text"
              >
                <Info className="h-3.5 w-3.5 shrink-0" />
                <span>{t("mapWorkbench.results.swotContinentalPassSelectedHint")}</span>
              </div>
            );
          }
          if (countHiddenContinentalPassSwotFootprints(scenes) > 0) {
            return (
              <div
                data-testid="swot-continental-pass-hint"
                role="note"
                className="shrink-0 flex items-center gap-1.5 px-3 py-1.5 bg-sp-surface-muted border-b border-sp-line text-xs text-sp-text-secondary"
              >
                <Info className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("mapWorkbench.results.swotContinentalPassHint")}</span>
              </div>
            );
          }
          return null;
        })()}

        {/* 组级地图范围隐藏/Solo 提醒横幅 */}
        {activeResourceId !== "atmospheric.gacos.ztd.v1" && (
          <SceneMapHiddenGroupsBanner
            hiddenCount={hiddenMapGroupCount}
            isSolo={Boolean(soloGroupObj)}
            onRestoreAll={handleRestoreAllMapGroups}
          />
        )}

        {/* B3(a): 任务创建反馈就地内联通知条 */}
        {taskOutcomeNotice && (() => {
          const missingRuntimeComponents =
            taskOutcomeNotice.tone === "danger" && onRequireRuntimeComponents
              ? detectMissingComponentsFromError(taskOutcomeNotice.text)
              : [];
          return (
            <div
              className={cn(
                "shrink-0 flex items-center justify-between px-4 py-2 text-xs border-b border-sp-line",
                taskOutcomeNotice.tone === "danger"
                  ? "bg-sp-danger-bg text-sp-danger-text"
                  : "bg-sp-surface-muted text-sp-text-secondary"
              )}
            >
              <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                {taskOutcomeNotice.tone === "danger" ? (
                  <AlertTriangle className="w-3.5 h-3.5 text-sp-status-danger shrink-0" />
                ) : (
                  <Info className="w-3.5 h-3.5 text-sp-text-secondary shrink-0" />
                )}
                <span className="min-w-0 break-words">{taskOutcomeNotice.text}</span>
                {missingRuntimeComponents.length > 0 && onRequireRuntimeComponents && (
                  <button
                    type="button"
                    data-testid="task-outcome-install-runtime-btn"
                    onClick={() => onRequireRuntimeComponents(missingRuntimeComponents, "failed_task")}
                    className="shrink-0 font-semibold text-sp-accent underline hover:opacity-80 cursor-pointer ml-1"
                  >
                    {t("shell.runtimeComponentPrompt.installBtn")}
                  </button>
                )}
              </div>
              <button
                type="button"
                onClick={onDismissTaskOutcomeNotice}
                aria-label={t("mapWorkbench.results.close")}
                title={t("mapWorkbench.results.close")}
                className="w-5 h-5 flex items-center justify-center rounded-sp-sm hover:opacity-75 transition-opacity cursor-pointer shrink-0 ml-2"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          );
        })()}

        {/* 检索状态横幅 */}
        {isSearching && (
          <div
            data-testid="search-status-banner"
            title={
              deliveryLoading
                ? t("mapWorkbench.results.loadingRemaining")
                : hasPreviousBatch
                ? t("mapWorkbench.results.previousBatchSearching")
                : t("mapWorkbench.results.searching")
            }
            className="flex h-8 shrink-0 items-center justify-between gap-2 bg-sp-surface-muted px-3 text-xs text-sp-text border-b border-sp-line font-medium overflow-hidden"
          >
            <div className="flex min-w-0 flex-1 items-center gap-2 overflow-hidden">
              <span className="relative inline-flex h-4 w-4 shrink-0 items-center justify-center" aria-hidden="true">
                {showSearchProgressSpinner && <Loader2 className="h-3.5 w-3.5 animate-spin text-sp-accent" />}
              </span>
              <span className="truncate whitespace-nowrap text-xs text-sp-text">
                {deliveryLoading
                  ? t("mapWorkbench.results.loadingRemaining")
                  : searchProgress?.stage === "planning"
                  ? t("mapWorkbench.results.stagePlanning")
                  : searchProgress?.stage === "requesting"
                  ? t("mapWorkbench.results.stageRequesting")
                  : searchProgress?.stage === "filtering"
                  ? t("mapWorkbench.results.stageFiltering")
                  : searchProgress?.stage === "freezing"
                  ? t("mapWorkbench.results.stageFreezing")
                  : t("mapWorkbench.results.searching")}
              </span>
              <span className="shrink-0 whitespace-nowrap rounded-sp-sm bg-sp-surface px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary border border-sp-line">
                {`${searchProgress?.items_kept ?? 0} / ${searchProgress?.items_cap ?? 0}`}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {hasPreviousBatch && (
                <span
                  title={t("mapWorkbench.results.retainedPreviousBatch", { total: totalCount })}
                  className="hidden xl:inline-block shrink-0 whitespace-nowrap font-mono text-xs text-sp-text-muted"
                >
                  {t("mapWorkbench.results.retainedPreviousBatch", { total: totalCount })}
                </span>
              )}
              {onCancelSearch && (
                <button
                  type="button"
                  onClick={onCancelSearch}
                  disabled={cancellingSearch}
                  aria-label={t("mapWorkbench.results.cancelSearchLabel")}
                  title={t("mapWorkbench.results.cancelSearchLabel")}
                  className="h-6 shrink-0 whitespace-nowrap px-2 inline-flex items-center gap-1 rounded-sp-sm text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover disabled:opacity-60 disabled:cursor-wait cursor-pointer"
                >
                  <X className="h-3.5 w-3.5 shrink-0" />
                  <span>{cancellingSearch ? t("mapWorkbench.results.cancellingSearch") : t("mapWorkbench.results.cancelSearch")}</span>
                </button>
              )}
            </div>
          </div>
        )}

        {/* 失败保留上一批横幅 */}
        {hasLastErrorWithBatch && !isSearching && (
          <div
            data-testid="retained-batch-error-banner"
            title={t("mapWorkbench.results.latestSearchFailed", { reason: localizedSourceFailureReason || t("mapWorkbench.results.noReasonReturned") })}
            className="flex h-8 shrink-0 items-center justify-between gap-2 bg-sp-warning-bg px-3 text-xs text-sp-warning-text border-b border-sp-line font-medium overflow-hidden"
          >
            <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-sp-status-warning" />
              <span className="truncate whitespace-nowrap">
                {t("mapWorkbench.results.latestSearchFailed", { reason: localizedSourceFailureReason || t("mapWorkbench.results.noReasonReturned") })}
              </span>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              <span className="whitespace-nowrap font-mono text-xs text-sp-warning-text/80">
                {t("mapWorkbench.results.continueBrowsing")}
              </span>
              {canSwitchToSystemProxyAndRetry && onTriggerSearch ? (
                <button
                  type="button"
                  data-testid="retained-search-switch-proxy-retry-btn"
                  disabled={isSearching || switchingSearchProxy}
                  onClick={() => void switchToSystemProxyAndRetry(onTriggerSearch)}
                  className="h-6 shrink-0 whitespace-nowrap px-2 inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface text-[13px] font-semibold text-sp-text hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
                >
                  <Globe className="h-3 w-3 shrink-0" />
                  <span>{t("settings.network.switchChannelToSystemProxyAndRetry")}</span>
                </button>
              ) : canCheckNetworkProxySettings && onOpenNetworkProxySettings ? (
                <button
                  type="button"
                  data-testid="retained-search-check-proxy-settings-btn"
                  onClick={onOpenNetworkProxySettings}
                  className="h-6 shrink-0 whitespace-nowrap px-2 inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface text-[13px] font-semibold text-sp-text hover:bg-sp-hover cursor-pointer"
                >
                  <Globe className="h-3 w-3 shrink-0" />
                  <span>{t("settings.network.checkNetworkProxySettings")}</span>
                </button>
              ) : null}
              {onTriggerSearch && (
                <button
                  type="button"
                  data-testid="retained-batch-retry-btn"
                  disabled={isSearching}
                  onClick={onTriggerSearch}
                  className="h-6 shrink-0 whitespace-nowrap px-2 inline-flex items-center gap-1 rounded-sp-sm text-xs font-medium text-sp-warning-text hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
                >
                  <RefreshCw className="h-3 w-3 shrink-0" />
                  <span>{L.resultsExtra.retryBtn}</span>
                </button>
              )}
            </div>
          </div>
        )}

        {/* 旧批次（超过 24 小时）过期提醒与一键强制刷新 */}
        {showStaleBatchBanner && (
          <div
            data-testid="stale-batch-banner"
            role="status"
            className="flex h-8 shrink-0 items-center justify-between gap-2 bg-sp-warning-bg/70 px-3 text-xs text-sp-warning-text border-b border-sp-line font-medium overflow-hidden"
          >
            <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
              <Clock className="h-3.5 w-3.5 shrink-0 text-sp-status-warning" />
              <span className="truncate whitespace-nowrap">
                {t("mapWorkbench.results.staleBatchNotice", { age: staleBatchAgeLabel ?? "" })}
              </span>
            </div>
            <button
              type="button"
              data-testid="stale-batch-refresh-btn"
              disabled={!canRefreshStaleBatch}
              title={!canRefreshStaleBatch ? t("mapWorkbench.desktop.aoiRequired") : t("mapWorkbench.results.refreshLatestResults")}
              onClick={() => (onRefreshSearch ?? handleWrappedTriggerSearch)()}
              className="h-6 shrink-0 whitespace-nowrap px-2 inline-flex items-center gap-1 rounded-sp-sm text-xs font-medium text-sp-warning-text hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
            >
              <RefreshCw className="h-3 w-3 shrink-0" />
              <span>{t("mapWorkbench.results.refreshLatestResults")}</span>
            </button>
          </div>
        )}

        {/* 结果行列表或空状态，底部留白 pb-20 确保最后一行不被浮动助手遮挡 */}
        {activeResourceId === "atmospheric.gacos.ztd.v1" ? (
          <GacosBatchPreviewPanel
            workingAoi={workingAoi}
            aoiLabel={aoiLabel}
            startDate={startDate}
            endDate={endDate}
            batchStatuses={gacosBatchStatuses}
            selectedBatchIndices={selectedGacosBatchIndices}
            onToggleBatchIndex={onToggleGacosBatchIndex}
            onSelectAllBatches={onSelectAllGacosBatches}
            onRetryBatch={onRetryGacosBatch}
            submitting={gacosSubmitting}
            sentinel1ImportInfo={gacosSentinel1ImportInfo}
            onImportFromSentinel1={onImportGacosFromSentinel1}
          />
        ) : sourceViewLoading ? (
          <div role="status" aria-busy="true" aria-label={t("mapWorkbench.desktop.sourceViewLoading")} className="flex-1 overflow-y-auto p-2">
            {showSourceViewSkeleton ? (
              <CatalogSkeletonRows rows={6} />
            ) : (
              <div className="h-full min-h-[280px]" />
            )}
          </div>
        ) : sourceViewError ? (
          <div className="flex-1 flex items-center justify-center">
            <EmptyState
              kind="failed"
              size="page"
              visual={<EmptyStateIcon name="alert" size={48} />}
              title={L.resultsExtra.listLoadFailedTitle}
              description={L.resultsExtra.listLoadFailedDesc}
              primaryAction={
                onRetrySourceView
                  ? {
                      label: t("mapWorkbench.results.retryLoadMore"),
                      onClick: onRetrySourceView,
                      loading: sourceViewLoading,
                    }
                  : undefined
              }
            />
          </div>
        ) : counts.headline === 0 && isSearching ? (
          showSearchProgressSpinner ? (
            <div role="status" aria-busy="true" aria-label={t("mapWorkbench.results.searching")} className="flex-1 overflow-y-auto p-2">
              <CatalogSkeletonRows rows={6} />
            </div>
          ) : (
            <div className="flex-1 flex items-center justify-center">
              <EmptyState
                kind="first-use"
                size="page"
                visual={<EmptyStateWireframe variant="scene-search" />}
                title={L.resultsExtra.searchingTitle}
              />
            </div>
          )
        ) : counts.headline === 0 && !isSearching && (searchError || activeSourceView?.last_error) ? (
          <div className="flex-1 flex items-center justify-center">
            <EmptyState
              kind="failed"
              size="page"
              visual={<EmptyStateIcon name="alert" size={48} />}
              title={L.resultsExtra.searchIncompleteTitle}
              description={
                localizedSourceFailureReason || L.resultsExtra.searchIncompleteFallback
              }
              primaryAction={{
                label: L.resultsExtra.retryBtn,
                onClick: onTriggerSearch,
                loading: isSearching,
              }}
              secondaryAction={
                canSwitchToSystemProxyAndRetry
                  ? {
                      label: t("settings.network.switchChannelToSystemProxyAndRetry"),
                      icon: <Globe aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />,
                      onClick: () => void switchToSystemProxyAndRetry(onTriggerSearch),
                      disabled: isSearching || switchingSearchProxy,
                      testId: "search-switch-proxy-retry-btn",
                    }
                  : canCheckNetworkProxySettings && onOpenNetworkProxySettings
                    ? {
                        label: t("settings.network.checkNetworkProxySettings"),
                        icon: <Globe aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />,
                        onClick: onOpenNetworkProxySettings,
                        testId: "search-check-proxy-settings-btn",
                      }
                    : undefined
              }
            />
          </div>
        ) : counts.headline === 0 && !isSearching ? (
          activeSourceView?.batch_id ? (
            <div className="flex-1 flex items-center justify-center">
              <EmptyState
                kind="no-results"
                size="page"
                visual={<EmptyStateWireframe variant="no-results" />}
                title={L.resultsExtra.noMatchTitle}
                description={L.resultsExtra.noMatchDesc}
                primaryAction={
                  onResetParams
                    ? { label: L.resultsExtra.resetFilterBtn, onClick: onResetParams }
                    : undefined
                }
              />
            </div>
          ) : (() => {
            const isDemPlanningMode = scientificMode === "dem" || activeSourceFamily === "dem";
            const isXyzDirectDownloadMode =
              activeResourceId === "auxiliary.xyz-tiles.v1" && !waybackTimelineCtx;
            if (isXyzDirectDownloadMode) {
              return (
                <div className="flex-1 flex items-center justify-center">
                  <EmptyState
                    kind="first-use"
                    size="page"
                    visual={<EmptyStateWireframe variant="scene-search" showAccentAction />}
                    title={L.resultsExtra.xyzDirectTitle}
                    description={
                      workingAoi
                        ? L.resultsExtra.xyzDirectDesc
                        : L.resultsExtra.xyzDirectNoAoiDesc
                    }
                    primaryAction={
                      workingAoi
                        ? undefined
                        : {
                            label: L.resultsExtra.drawAoiBtn,
                            onClick: () => {
                              onDrawModeChange("rect");
                              onDrawActiveChange(true);
                            },
                          }
                    }
                  />
                </div>
              );
            }
            return (
              <div className="flex-1 flex items-center justify-center">
                <EmptyState
                  kind="first-use"
                  size="page"
                  visual={<EmptyStateWireframe variant="scene-search" showAccentAction />}
                  title={
                    workingAoi
                      ? aoiLabel
                        ? isDemPlanningMode
                          ? t("mapWorkbench.results.locatedAoi", { label: aoiLabel })
                          : L.resultsExtra.emptyLocatedAoi.replace("{label}", aoiLabel)
                        : isDemPlanningMode
                          ? t("mapWorkbench.results.selectedAoi")
                          : L.resultsExtra.emptySelectedAoi
                      : isDemPlanningMode
                        ? t("mapWorkbench.results.demEmptyTitle")
                        : L.resultsExtra.emptySearchTitle
                  }
                  description={
                    isDemPlanningMode
                      ? workingAoi
                        ? t("mapWorkbench.results.demEmptyWithAoiDesc")
                        : t("mapWorkbench.results.demEmptyNoAoiDesc")
                      : workingAoi
                        ? L.resultsExtra.emptySearchWithAoiDesc
                        : L.resultsExtra.emptySearchNoAoiDesc
                  }
                  primaryAction={
                    workingAoi
                      ? {
                          label: isDemPlanningMode ? t("mapWorkbench.conditions.planDem") : L.resultsExtra.startSearchBtn,
                          onClick: onTriggerSearch,
                        }
                      : {
                          label: L.resultsExtra.drawAoiBtn,
                          onClick: () => {
                            onDrawModeChange("rect");
                            onDrawActiveChange(true);
                          },
                        }
                  }
                />
              </div>
            );
          })()
        ) : (
          <div
            ref={setResultsScrollRef}
            data-testid="results-scroll-container"
            onScroll={(e) => {
              if (restoringScrollRef.current || !activeBatchViewKey) return;
              setResultBatchScrollTop(activeBatchViewKey, e.currentTarget.scrollTop);
            }}
            className="flex-1 min-h-0 overflow-y-auto sp-scroll-gutter pb-20"
          >
            <div className="flex flex-col">
              <SceneGroupedResultsList
                scenes={sortedScenes}
                groups={groupedSarStacks}
                groupingMode={effectiveGroupingMode}
                collapsedKeys={collapsedStackKeys}
                groupMapVisibility={groupMapVisibility}
                rowStates={rowStates}
                virtualization={{
                  virtualList: resultsVirtualList,
                  rows: virtualResultRows,
                }}
                getGroupCheckState={(selectableGroupIds) =>
                  checkStateInScope(selectableGroupIds, checkedSceneIds, allMatchState)
                }
                onToggleCollapse={toggleStackCollapse}
                onToggleGroupCheck={(selectableGroupIds, stackCheckState) => {
                  const allStackChecked = stackCheckState === "all";
                  if (onToggleSelectCurrentPage) {
                    onToggleSelectCurrentPage(selectableGroupIds);
                  } else {
                    for (const id of selectableGroupIds) {
                      const checked = isRowCheckedInScope(
                        id,
                        rowStates?.get(id),
                        checkedSceneIds,
                        allMatchState
                      );
                      if (allStackChecked ? checked : !checked) {
                        onToggleCheckScene(id);
                      }
                    }
                  }
                }}
                onToggleMapVisibility={(key) => handleToggleGroupMapVisibility(key)}
                onToggleMapSolo={handleToggleGroupMapSolo}
                renderRow={(scene, rowIdx, meta) => {
                  const isStackScene = Boolean(meta?.isStackScene);
                  return (
                    <CatalogResultRow
                      key={scene.scene_id}
                      scene={scene}
                      className="sp-stagger-fade-row"
                      style={{ "--row-index": Math.min(rowIdx, 10) } as React.CSSProperties}
                      batchId={shownBatchId}
                      rowState={rowStates?.get(scene.scene_id)}
                      task={
                        rowStates?.get(scene.scene_id)?.task_id
                          ? tasksById?.get(rowStates.get(scene.scene_id)!.task_id!)
                          : undefined
                      }
                      isSelected={selectedSceneId === scene.scene_id}
                      isChecked={isRowCheckedInScope(
                        scene.scene_id,
                        rowStates?.get(scene.scene_id),
                        checkedSceneIds,
                        allMatchState
                      )}
                      isCreating={creatingItemIds?.has(scene.scene_id)}
                      isFailureExpanded={expandedFailureSceneIds.has(scene.scene_id)}
                      family={activeSourceFamily}
                      hideDownload={isSearchOnly}
                      onToggleFailureExpand={handleToggleFailureExpand}
                      onSelectScene={handleSelectSceneRow}
                      onFocusScene={handleFocusScene}
                      onHoverChange={handleHoverSceneChange}
                      onToggleCheckScene={onToggleCheckScene}
                      onRowAction={onRowAction}
                      canOpticalAoiClip={canRowOpticalAoiClip ? canRowOpticalAoiClip(scene) : false}
                      onOpticalAoiClip={onOpenRowOpticalAoiClip}
                      onPreviewScene={
                        !isStackScene && scene.scene_id.startsWith("wayback::")
                          ? onPreviewWaybackScene
                          : onPreviewGeeScene
                      }
                      isPreviewPinned={
                        !isStackScene && scene.scene_id.startsWith("wayback::")
                          ? Boolean(
                              waybackPreviewActive &&
                                scene.scene_id === `wayback::${waybackTimelineCtx?.activeVersionId ?? ""}`,
                            )
                          : pinnedPreviewIds.has(scene.scene_id)
                      }
                      onTogglePinPreview={
                        scene.scene_id.startsWith("wayback::")
                          ? undefined
                          : togglePinPreviewScene
                      }
                      {...(() => {
                        const sceneSupportsOrbit =
                          isSentinel1 &&
                          companionState.preciseOrbit &&
                          !isNisarRslcProduct(scene.sar_product) &&
                          !isNisarSceneRow(scene) &&
                          isSentinel1OrbitScene(scene);
                        if (
                          !isSarCompanion ||
                          scene.scene_id.startsWith("gee-") ||
                          !(sceneSupportsOrbit || companionState.dem || companionState.gacos)
                        ) {
                          return {};
                        }
                        const orbitMatched =
                          sceneSupportsOrbit && calculateOrbitMatch([scene], activeResourceId).matchedCount > 0;
                        const orbitPending = sceneSupportsOrbit && !orbitMatched;
                        const text = [
                          sceneSupportsOrbit
                            ? orbitMatched
                              ? t("panels.companionDownload.orbitMatchedCompact")
                              : t("panels.companionDownload.orbitPendingCompact")
                            : null,
                          companionState.dem ? "30 m DEM" : null,
                          companionState.gacos ? L.gacos.syncSubmitLabel : null,
                        ]
                          .filter(Boolean)
                          .join(" · ");
                        return {
                          companionStatusText: text || undefined,
                          companionStatusTitle: orbitPending
                            ? t("panels.companionDownload.orbitPendingTooltip")
                            : undefined,
                          companionStatusTone: (orbitPending ? "pending" : orbitMatched ? "ready" : "neutral") as
                            | "pending"
                            | "ready"
                            | "neutral",
                        };
                      })()}
                    />
                  );
                }}
              />
              {arrival !== "ready" && !loadMoreError && (
                <div
                  data-testid="result-page-loading"
                  role="status"
                  aria-busy="true"
                  aria-label={t("mapWorkbench.results.pageLoading")}
                  className={cn(
                    "px-2",
                    arrival === "pending" ? "min-h-40 py-2" : "min-h-11 py-1",
                  )}
                >
                  {showResultPageSkeleton ? (
                    <CatalogSkeletonRows rows={arrival === "pending" ? 5 : 2} />
                  ) : (
                    <div className={arrival === "pending" ? "min-h-36" : "min-h-9"} />
                  )}
                </div>
              )}
              {(loadMoreError || (arrival === "ready" && (hasMoreResults || loadingMore))) && (
                <div className="flex min-h-11 flex-wrap items-center justify-center gap-2 px-4 py-2 text-xs text-sp-text-secondary">
                  <button
                    type="button"
                    onClick={onLoadMore}
                    aria-busy={loadingMore || deliveryLoading}
                    disabled={loadingMore || deliveryLoading || !onLoadMore}
                    className="inline-flex min-w-[104px] justify-center items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-1.5 font-medium text-sp-text hover:bg-sp-hover disabled:cursor-wait disabled:opacity-60 cursor-pointer transition-colors"
                  >
                    {showLoadMoreSpinner && <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />}
                    <span>{loadMoreError ? t("mapWorkbench.results.retryLoadMore") : t("mapWorkbench.results.loadMore")}</span>
                  </button>
                  {hasMoreResults && (
                    <button
                      type="button"
                      data-testid="btn-load-all-results"
                      onClick={onLoadAll}
                      aria-busy={loadingMore || deliveryLoading}
                      disabled={loadingMore || deliveryLoading || !onLoadAll}
                      className="inline-flex min-w-[96px] justify-center items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-1.5 font-medium text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover disabled:cursor-wait disabled:opacity-60 cursor-pointer transition-colors"
                    >
                      <span>{loadingMore || deliveryLoading ? t("mapWorkbench.results.loadingAll") : t("mapWorkbench.results.loadAll")}</span>
                    </button>
                  )}
                  {loadMoreError && (
                    <span className="text-sp-danger-text">{loadMoreError}</span>
                  )}
                </div>
              )}
              <div className="h-12 shrink-0" aria-hidden="true" data-testid="results-scroll-bottom-spacer" />
            </div>
          </div>
        )}

        {/* 结果栏底部操作条 (改版第 7 步) */}
        {activeResourceId !== "atmospheric.gacos.ztd.v1" && (scenes.length > 0 || showCompanionPopover) && (
        <div
          data-testid="results-footer-bar"
          data-companion-only={scenes.length === 0 ? "true" : undefined}
          className={cn(
            "shrink-0 flex items-center gap-2 px-3 py-2 border-t border-sp-line bg-sp-card",
            scenes.length > 0 ? "justify-between" : "justify-end",
          )}
        >
          {scenes.length > 0 && (
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-xs text-sp-text-secondary truncate">
              {summary.count > 0 ? (
                <>
                  <span className="font-semibold text-sp-text tabular-nums">
                    {t("panels.companionDownload.selectedScenesCompact", { count: summary.count })}
                  </span>
                  {companionState.preciseOrbit && isSentinel1 && (
                    <span
                      title={
                        orbitMatch.pendingCount > 0
                          ? t("panels.companionDownload.orbitPendingTooltip")
                          : undefined
                      }
                      className="text-sp-text-muted ml-1.5 before:content-['·'] before:mr-1.5"
                    >
                      {orbitMatch.pendingCount === 0
                        ? t("panels.companionDownload.orbitMatchedCompact")
                        : orbitMatch.pendingCount >= summary.count
                          ? t("panels.companionDownload.orbitPendingCompact")
                          : t("panels.companionDownload.orbitPendingCountCompact", {
                              count: orbitMatch.pendingCount,
                            })}
                    </span>
                  )}
                  {isSarCompanion && companionState.dem && (
                    <span className="text-sp-text font-medium before:content-['·_']">
                      30 m DEM
                    </span>
                  )}
                  {isSarCompanion && companionState.gacos && (
                    <span className="text-sp-text font-medium before:content-['·_']">
                      {L.gacos.footerCountLabel.replace("{count}", String(gacosEstimate.requestCount))}
                    </span>
                  )}
                </>
              ) : (
                <span>{t("mapWorkbench.results.selectScenesTitle")}</span>
              )}
            </span>
          </div>
          )}

          {showCompanionPopover && (
            <div className="relative flex items-center gap-2 shrink-0">
              {/* 配套下载按钮 */}
              <button
                type="button"
                data-testid="btn-companion-download"
                onClick={() => setCompanionPopoverOpen((prev) => !prev)}
                className={cn(
                  "eo-tactile-secondary h-8 px-2.5 rounded-sp-sm border text-xs font-medium inline-flex items-center gap-1 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                  companionPopoverOpen || (companionState.preciseOrbit && isSentinel1) || companionState.dem || companionState.gacos
                    ? "bg-sp-selected text-sp-text border-sp-text/25"
                    : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
                )}
              >
                <span>{companionButtonLabel}</span>
                <ChevronDown className={cn("h-3.5 w-3.5 transition-transform", companionPopoverOpen && "rotate-180")} />
              </button>

              {/* 配套下载弹层 */}
              <CompanionDownloadPopover
                isOpen={companionPopoverOpen}
                onClose={() => setCompanionPopoverOpen(false)}
                activeResourceId={activeResourceId}
                selectedScenes={checkedScenesList}
                batchScenes={scenes}
                workingAoiBbox={workingAoi}
                companionState={companionState}
                onCompanionStateChange={setCompanionState}
                onTriggerStandaloneCompanion={
                  onTriggerStandaloneCompanion
                    ? async () => {
                        await onTriggerStandaloneCompanion();
                        setCompanionPopoverOpen(false);
                      }
                    : undefined
                }
                onJumpToGacos={onJumpToGacos}
                standaloneBusy={standaloneCompanionBusy}
              />
            </div>
          )}
        </div>
        )}
      </section>
      )}

      {catalogOpen && (
        <LazyChunkErrorBoundary compact>
          <React.Suspense fallback={null}>
            <DataSourceCatalogModal
              isOpen={catalogOpen}
              lockedToGee={catalogGeeOnly || scientificMode === "gee"}
              onClose={() => {
                setCatalogOpen(false);
                setCatalogGeeOnly(false);
              }}
              availableSources={availableSources}
              activeResourceId={activeResourceId}
              onSelectSource={(resourceId) => {
                void Promise.resolve(onSelectSource(resourceId)).catch(() => {});
              }}
              workingBbox={workingAoi}
              onOpenAccountSettings={
                onOpenSettings
                  ? () => {
                      setCatalogOpen(false);
                      onOpenSettings();
                    }
                  : undefined
              }
            />
          </React.Suspense>
        </LazyChunkErrorBoundary>
      )}

      {/* 就地登录引导弹窗（Component 自身已是 fixed z-[2600] 模态层，避免外层 stacking context 压低层级） */}
      {inlineLoginError && onCloseInlineLogin && onSuccessInlineLogin && onOpenSettings && (
        <InplaceLoginCard
          error={inlineLoginError}
          fromCompanionDownload={Boolean(
            (inlineLoginError as TypedError & { companion_setup?: boolean }).companion_setup
          )}
          onClose={onCloseInlineLogin}
          onSuccess={onSuccessInlineLogin}
          onOpenSettings={onOpenSettings}
        />
      )}
    </div>
  );
}
