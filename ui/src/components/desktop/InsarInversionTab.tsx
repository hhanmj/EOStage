import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  Copy,
  Download,
  FileCode2,
  FolderOpen,
  FolderPlus,
  Layers,
  Loader2,
  Map as MapIcon,
  Minus,
  Play,
  RefreshCw,
  Settings,
  ShieldCheck,
  Square,
  Trash2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  inspectExternalGis,
  isTauriDesktopHost,
  pickDirectory,
  pickOpenFile,
  type ExternalGisInspectReport,
} from "@/lib/bridge";
import { formatBytes } from "@/shell/api/rowProjection";
import { selectCanonicalInsarModeQuality } from "@/lib/insarModeQuality";
import { sanitizeInsarLiveContextText } from "@/lib/insarLiveContext";
import {
  extractHyp3ErrorMessage,
  extractInsarErrorCode,
  hyp3OpenOutputDir,
  hyp3PrepareMintpyWorkspace,
  type Hyp3Deployment,
  type Hyp3MintpyTropoMethod,
  type Hyp3MintpyUnwrapErrorMethod,
  type Hyp3TrackedJob,
} from "@/shell/api/hyp3";
import {
  hasIfgManifestTestAdapterForTests,
  ifgManifestImportLocalDir,
  ifgManifestList,
  ifgManifestOpenDir,
  ifgManifestPrepareWorkspace,
  ifgManifestRemoveStack,
  ifgManifestVerifyStack,
  type IfgProductEntry,
  type IfgSourceKind,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import {
  applyInsarPipelineEvent,
  insarCheckTransitWeather,
  insarMintpyApplyCorrections,
  insarMintpyCancelRun,
  insarMintpyExport,
  insarMintpyGetRunStatus,
  insarMintpyQueryPixel,
  insarMintpyQueryResult,
  insarMintpyRunPipeline,
  normalizePipelineLogStage,
  resolveNisarPipelineOptions,
  resolvePipelineTargetSourceKind,
  subscribeInsarPipelineEvents,
  type InsarErrorPrescription,
  type InsarPipelineRunStatus,
  type InsarModeQualityVerdict,
  type InsarTransitWeatherReport,
} from "@/shell/api/insarMintpy";
import {
  buildGacosCrosscheckPayload,
  extractCalendarYyyyMmDd,
  extractGranuleUtcTimestamps,
  formatWeatherError,
  isValidWgs84Bbox,
  parseStrictUtcTimestamp,
  utmBoundsToWgs84Bbox,
  weatherCrosscheckGacosEra5,
  weatherListStagedEra5,
  weatherPlanAtmosphericQuery,
  type InsarAtmosphericEpochPoint,
  type ParsedStagedEra5File,
  type WeatherCrosscheckResponse,
  type WeatherPlanQueryResponse,
} from "@/shell/api/weather";
import {
  generateMintpyPrepBundle,
  groupMintpyReadyBatches,
  triggerTextFileDownload,
} from "@/lib/insarBaselinePlot";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon } from "@/components/ui/EmptyStateVisuals";
import { MiddleTruncateText } from "@/components/ui/MiddleTruncateText";
import { SpSelect } from "@/components/ui/SpSelect";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import {
  buildInsarMapOverlayFromResult,
  createInsarMapGenerationTracker,
  resolveExecutedTroposphere,
  type InsarMapOverlayLayer,
} from "@/lib/insarMapOverlay";
import type { Hyp3DinsarPairResult } from "@/shell/api/insarDinsar";
import {
  normalizeVelocityColormap,
  type InsarStretchMode,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";
import {
  InsarMintpyResultPanel,
  type MintpyCorrectionsSummary,
  type MintpyOverviewData,
  type MintpyPixelData,
} from "./InsarMintpyResultPanel";
import { BurstSafePreflightCard } from "./BurstSafePreflightCard";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import { InsarLogDrawer } from "./InsarLogDrawer";
import { InsarAssistantTrigger } from "./InsarAssistantTrigger";
import { InsarStudyAreaPresetSelector } from "./InsarStudyAreaPresetSelector";
import type { PinnedPixelSeriesInput } from "@/lib/insarMintpyPlot";
import {
  InsarTimeSeriesDrawer,
  computeReReferencedSeries,
  type InsarTimeSeriesReferencePixel,
} from "./InsarTimeSeriesDrawer";
import {
  InsarCfGridMountPanel,
  type CfGridInspectSelection,
} from "./InsarCfGridMountPanel";
import type { CfGridInspectionController } from "@/lib/useCfGridInspection";
import {
  extractFirstValidStepDate,
  formatPointSeriesCsv,
  hasInsarTsTestAdapter,
  insarTsQueryPoint,
  isFiniteNumber,
  isInsarTsDesktopRuntimeAvailable,
  normalizeYyyyMmDd,
  resolveAuthorizedTsTargetWithMovedFallback,
  type InsarTsFitModel,
} from "@/lib/insarTsBridge";
import {
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  evaluateInsarPresetRedlines,
  getEffectivePresetMintPyForBand,
  listInsarStudyAreaPresets,
  normalizeStepFuncDateForMintpy,
  type InsarEmpiricalPresetSpec,
  type InsarRadarBand,
  type InsarStudyAreaPresetId,
} from "@/lib/insarEmpiricalPresets";
import type { InsarParamPatch } from "@/lib/insarParamSuggestions";
import type { InsarL2EngineKind, InsarSopRecipeId } from "@/shell/api/insarProject";
import {
  INSAR_PIPELINE_DISPLAY_STAGES,
  resolveInsarEffectiveRunState,
  type InsarRunStageFailure,
} from "@/lib/insarPipelineStages";
import { formatPipelineDuration } from "@/lib/insarPipelineFormatting";

export type InsarInversionSubStep = "03" | "04" | "05";

export interface InsarInversionRuntimeSummary {
  mintpyReady: boolean;
  envLabel: string;
  probing: boolean;
  stackCount: number | null;
  activeStackName: string | null;
  pipelineState: string | null;
  hasResults: boolean;
  resultMeta: string | null;
  activeError: string | null;
  // Real machine error code for the active inversion diagnostic (for example
  // `MINTPY_ENV_MISSING` / `INSAR_DISCONNECTED_NETWORK`), kept separate from
  // the user-visible `activeError` summary so the snapshot preserves identity.
  activeErrorCode: string | null;
  // WS2: real stack readiness + network identity + pipeline stage records so
  // the passive snapshot never guesses from a stack name or staged scenes.
  stackReady: boolean;
  epochCount: number;
  pairCount: number;
  currentStep: string | null;
  stageRecords: Array<{ step: string; status: string }>;
  // Canonical Python/Rust verdict projected unchanged into the passive Agent
  // context so the copilot cannot report a clean run that the UI marks RISK.
  modeQuality?: InsarModeQualityVerdict | null;
  /** Optional live log lines & active workspace dir projected to the standardized workbench. */
  workspaceDir?: string | null;
  mintpyDir?: string | null;
  previewPngDataUrl?: string | null;
  overviewStats?: MintpyOverviewData["stats"] | null;
  velocityColormap?: InsarVelocityColormap;
  velocityMinSpatialCoh?: number;
  velocityVabsOverride?: number | null;
  velocityStretchMode?: InsarStretchMode;
  velocityVminOverride?: number | null;
  velocityVmaxOverride?: number | null;
  /** Latest user-requested display settings (updated before debounce/worker redraw). */
  requestedVelocityColormap?: InsarVelocityColormap;
  requestedVelocityStretchMode?: InsarStretchMode;
  requestedVelocityVabsOverride?: number | null;
  requestedVelocityVminOverride?: number | null;
  requestedVelocityVmaxOverride?: number | null;
  /** Real QGIS export provenance fields forwarded into InsarSyncedViewport. */
  condaEnvPath?: string | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
  activeVelocityFile?: string | null;
  deformationTifPath?: string | null;
  logsTail?: string[];
  logsByStep?: Array<{ step: string; line: string }>;
  runId?: string | null;
}

export interface InsarPipelineProjectContext {
  projectId: string;
  recipeId: InsarSopRecipeId;
  l2Engine: InsarL2EngineKind;
}

export interface InsarPipelineSettledEvent {
  runId: string;
  finalState: "completed" | "failed" | "cancelled";
  workspaceDir: string | null;
  mintpyDir: string | null;
  pairCount: number | null;
  epochCount: number | null;
  minMmYr: number | null;
  maxMmYr: number | null;
  meanMmYr: number | null;
  p98AbsMmYr: number | null;
  validSampledPixels: number | null;
  durationMsTotal: number | null;
  colormap?: string | null;
  modeQualityStatus: string | null;
  modeQualityVerdictId: string | null;
  previewPngPath: string | null;
  previewPngDataUrl?: string | null;
  mapOverlayPngPath: string | null;
  mapOverlayBoundsLatLon: [number, number, number, number] | null;
  timeseriesBaseSha256: string | null;
  paramsSnapshot: Record<string, unknown>;
  projectContext?: InsarPipelineProjectContext | null;
}

export interface InsarInversionWorkbenchController {
  runPipeline: (
    overrideParams?: Record<string, unknown>,
    overrideWorkspaceDir?: string | null,
    overrideManifestId?: string | null,
    projectContext?: InsarPipelineProjectContext | null,
  ) => Promise<void>;
  cancelPipeline: (overrideWorkspaceDir?: string | null) => Promise<void>;
  hydrateWorkspace: (workspaceDir: string | null, projectId?: string | null) => Promise<void>;
  pushOverviewToMap: (preferredTitle?: string | null) => void;
  updateVelocityDisplay: (
    patch: {
      colormap?: InsarVelocityColormap;
      minSpatialCoh?: number;
      vabsOverrideMmYr?: number | null;
      stretchMode?: InsarStretchMode;
      vminOverrideMmYr?: number | null;
      vmaxOverrideMmYr?: number | null;
    },
    workspaceDirOverride?: string | null,
  ) => Promise<void>;
  hydrateAndPushOverviewToMap: (
    workspaceDir: string | null,
    preferredTitle?: string | null,
    sourceKindOverride?: string | null,
  ) => Promise<void>;
  importLocalDir: () => Promise<void>;
  verifyStack: (stackId: string) => Promise<void>;
  prepareWorkspace: (stackId: string) => Promise<void>;
  syncEffectiveParams: (effectiveParams: Record<string, unknown>) => void;
}

export interface InsarInversionTabProps {
  active: boolean;
  /** Whether the parent InSAR page route is currently visible (false while hidden in #/settings). */
  pageActive?: boolean;
  deployment?: Hyp3Deployment;
  jobs: Hyp3TrackedJob[];
  defaultOutputDir?: string | null;
  selectedBatchName: string | null;
  onSelectBatchName: (name: string | null) => void;
  activeSubStep?: InsarInversionSubStep;
  onSelectSubStep?: (step: InsarInversionSubStep) => void;
  controlledByParent?: boolean;
  onRuntimeStatusChange?: (summary: InsarInversionRuntimeSummary) => void;
  onGoToJobs?: () => void;
  onOpenRuntimeSettings?: () => void;
  onOpenInsarHyp3?: () => void;
  onOpenGacosRequest?: () => void;
  onPushToMap?: (layer: InsarMapOverlayLayer) => void;
  onPreviewExportOnMap?: (filePath: string) => void | Promise<void>;
  inspectExternalGisOverride?: () => Promise<ExternalGisInspectReport | null>;
  /** Open docked InSAR Assistant to recommend troposphere correction mode. */
  onRecommendTropoMode?: () => void;
  /** Open docked InSAR Assistant to diagnose a pipeline error or prescription. */
  onDiagnosePipelineError?: (errorSummary?: string | null) => void;
  /** Open docked InSAR Assistant to interpret Step 05 velocity/quality results. */
  onInterpretResults?: () => void;
  /** Report current Step 04 form parameters for parameter-suggestion diff previews. */
  onStep04ParamsChange?: (params: {
    coherenceThreshold: string;
    tropoMethod: Hyp3MintpyTropoMethod;
    unwrapErrorMethod: Hyp3MintpyUnwrapErrorMethod;
    referenceLalo: string;
  }) => void;
  /** Explicit user-confirmed parameter patch applied from the InSAR Assistant card. */
  externalParamPatch?: { nonce: number; patch: InsarParamPatch } | null;
  /** Controlled visibility for Step 03 right workspace rail (used for <1440px mutual exclusion). */
  step03RightPaneOpen?: boolean;
  /** Controlled visibility for Step 04 left parameter rail (used for <1440px mutual exclusion). */
  step04LeftPaneOpen?: boolean;
  /** Imperative controller bridge allowing Standardized Workbench to invoke real IPC actions. */
  workbenchControllerRef?: React.MutableRefObject<InsarInversionWorkbenchController | null>;
  /** Fires strictly once whenever a real pipeline run settles (even while Step 04 is hidden). */
  onPipelineSettled?: (event: InsarPipelineSettledEvent) => void;
  /** Fires when user imports/prepares a stack or workspace so parent can auto-link the project. */
  onStackOrWorkspaceBound?: (binding: { stackId?: string | null; workspaceDir?: string | null }) => void;
  /** Fires after any manifest mutation (import/verify/remove) so parent refreshes stack lists & workbench QC. */
  onManifestChanged?: () => void;
  /** Opens a local HyP3 single-pair folder or ZIP straight into D-InSAR map view (skipping MintPy). */
  onOpenLocalHyp3DinsarPair?: (inputPath: string) => void | Promise<void>;
  /** True while a local HyP3 single-pair D-InSAR import is running. */
  openingLocalHyp3Pair?: boolean;
  /** Active Cloud HyP3 single-pair D-InSAR result (renders honest summary on unlocked Step 05). */
  activeDinsarPair?: Hyp3DinsarPairResult | null;
  /** Active workflow family (`dinsar` vs `sbas`) so Step 05 renders the matching result view. */
  workflowFamily?: "dinsar" | "sbas";
  /** Optional list of registered V2 workspace root_dir paths for nested MintPy resolution. */
  registeredWorkspaceRoots?: readonly string[];
  /** Re-pushes the active single-pair D-InSAR layer onto the Map Workbench. */
  onReopenActiveDinsarMap?: () => void;
  /** Single shared CF-1.8 cube inspection controller owned by DesktopWorkbench. */
  cfGridInspection?: CfGridInspectionController;
  /** Switches back to the live Map Workbench when picking CF transect endpoints. */
  onNavigateToMap?: () => void;
  /** Reports active InSAR workspace roster upward so reload auto-reattach covers InSAR-only roots. */
  onInsarWorkspaceRootsChange?: (roots: readonly string[], activeInsarWorkspaceDir: string | null) => void;
}

interface WorkspaceSummaryView {
  stack_id?: string;
  effective_input_dir?: string;
  workspace_dir: string;
  unpacked_pair_count: number;
  total_pair_count: number;
  valid_bperp_count: number;
  generated_files: string[];
  warnings: string[];
}

function buildSyntheticStacksFromJobs(
  jobs: Hyp3TrackedJob[],
  deployment: Hyp3Deployment,
): IfgStackSummary[] {
  return groupMintpyReadyBatches(jobs).map((b) => ({
    stack_id: `synth:${deployment}:${b.batchName}`,
    name: b.batchName,
    source_kind: "hyp3" as const,
    source_deployment: deployment,
    root_dir: null,
    workspace_dir: null,
    product_count: b.jobCount,
    ready_product_count: b.jobCount,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: b.totalBytes,
    has_conncomp_all: b.hasConncompAll,
    has_lv_phi_any: false,
    epoch_dates: [],
    duplicate_pair_warnings: [],
    job_types: b.jobTypes,
    geometry_status: "unchecked" as const,
    geometry_detail: null,
    crs_epsg: null,
    common_bounds: null,
    needs_clip_align: null,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "",
    updated_at: "",
  }));
}

function manifestSourceLabelKey(kind: IfgSourceKind) {
  switch (kind) {
    case "hyp3":
      return "panels.hyp3.manifestSourceHyp3" as const;
    case "local_dir":
      return "panels.hyp3.manifestSourceLocal" as const;
    case "licsar":
      return "panels.hyp3.manifestSourceLicsar" as const;
    case "aria_gunw":
      return "panels.hyp3.manifestSourceAriaGunw" as const;
    case "nisar_gunw":
      return "panels.hyp3.manifestSourceNisarGunw" as const;
    case "opera":
      return "panels.hyp3.manifestSourceOpera" as const;
    case "egms":
      return "panels.hyp3.manifestSourceEgms" as const;
    case "local_isce":
      return "panels.hyp3.manifestSourceIsce" as const;
    case "remote_hpc":
      return "panels.hyp3.manifestSourceRemoteHpc" as const;
    default:
      return "panels.hyp3.manifestSourceLocal" as const;
  }
}

export function InsarInversionTab({
  active,
  pageActive = active,
  deployment = "basic",
  jobs,
  defaultOutputDir = null,
  selectedBatchName,
  onSelectBatchName,
  activeSubStep,
  onSelectSubStep,
  controlledByParent = false,
  onRuntimeStatusChange,
  onGoToJobs,
  onOpenRuntimeSettings,
  onOpenInsarHyp3,
  onOpenGacosRequest,
  onPushToMap,
  onPreviewExportOnMap,
  inspectExternalGisOverride,
  onRecommendTropoMode,
  onDiagnosePipelineError,
  onInterpretResults,
  onStep04ParamsChange,
  externalParamPatch,
  step03RightPaneOpen = true,
  step04LeftPaneOpen = true,
  workbenchControllerRef,
  onPipelineSettled,
  onStackOrWorkspaceBound,
  onManifestChanged,
  onOpenLocalHyp3DinsarPair,
  openingLocalHyp3Pair = false,
  activeDinsarPair = null,
  workflowFamily = "sbas",
  registeredWorkspaceRoots,
  onReopenActiveDinsarMap,
  cfGridInspection,
  onNavigateToMap,
  onInsarWorkspaceRootsChange,
}: InsarInversionTabProps) {
  const { t } = useI18n();
  const [internalSubStep, setInternalSubStep] = useState<InsarInversionSubStep>("03");
  const currentStep: InsarInversionSubStep = activeSubStep ?? internalSubStep;
  const selectSubStep = useCallback(
    (step: InsarInversionSubStep) => {
      if (onSelectSubStep) {
        onSelectSubStep(step);
      } else {
        setInternalSubStep(step);
      }
    },
    [onSelectSubStep]
  );
  const [manifestStacks, setManifestStacks] = useState<IfgStackSummary[]>([]);
  const [hasLoadedManifestOnce, setHasLoadedManifestOnce] = useState<boolean>(false);
  const [usingBridgeFallback, setUsingBridgeFallback] = useState<boolean>(false);
  const [loadingManifest, setLoadingManifest] = useState<boolean>(false);
  const [manifestError, setManifestError] = useState<string | null>(null);
  const [manifestErrorCode, setManifestErrorCode] = useState<string | null>(null);
  const [importPanelOpen, setImportPanelOpen] = useState<boolean>(false);
  const [importDirText, setImportDirText] = useState<string>("");
  const [importingLocal, setImportingLocal] = useState<boolean>(false);
  const [dinsarQuickImportOpen, setDinsarQuickImportOpen] = useState<boolean>(false);
  const [dinsarQuickPathText, setDinsarQuickPathText] = useState<string>("");
  const [dinsarQuickPathFocused, setDinsarQuickPathFocused] = useState<boolean>(false);
  const activeDinsarPairKey = activeDinsarPair
    ? `${activeDinsarPair.pair_id}:${activeDinsarPair.workspace_dir}`
    : "";
  useEffect(() => {
    setDinsarQuickPathFocused(false);
  }, [activeDinsarPairKey, currentStep, workflowFamily]);
  const [cfGridPanelOpen, setCfGridPanelOpen] = useState<boolean>(false);
  const [verifyingStackId, setVerifyingStackId] = useState<string | null>(null);
  const [removingStackId, setRemovingStackId] = useState<string | null>(null);

  const [tropoMethod, setTropoMethod] = useState<Hyp3MintpyTropoMethod>("no");
  const [nisarApplyIono, setNisarApplyIono] = useState<boolean>(true);
  const [nisarFrequency, setNisarFrequency] = useState<"A" | "B">("A");
  const [nisarPolarization, setNisarPolarization] = useState<string>("AUTO");
  const lastSyncedNisarParamsRef = useRef<{
    applyIono: boolean;
    frequency: "A" | "B";
    polarization: string;
  } | null>(null);
  const [gisReport, setGisReport] = useState<ExternalGisInspectReport | null>(null);
  const [probingEnv, setProbingEnv] = useState<boolean>(false);
  const [selectedCondaPrefix, setSelectedCondaPrefix] = useState<string>("");
  const [velocityColormap, setVelocityColormap] = useState<InsarVelocityColormap>("roma");
  const [velocityMinSpatialCoh, setVelocityMinSpatialCoh] = useState<number>(0.4);
  const [velocityVabsOverride, setVelocityVabsOverride] = useState<number | null>(null);
  const [velocityStretchMode, setVelocityStretchMode] = useState<InsarStretchMode>("auto");
  const [velocityVminOverride, setVelocityVminOverride] = useState<number | null>(null);
  const [velocityVmaxOverride, setVelocityVmaxOverride] = useState<number | null>(null);
  const [requestedDisplayState, setRequestedDisplayState] = useState<{
    colormap: InsarVelocityColormap;
    minSpatialCoh: number;
    vabsOverrideMmYr: number | null;
    stretchMode: InsarStretchMode;
    vminOverrideMmYr: number | null;
    vmaxOverrideMmYr: number | null;
  }>({
    colormap: "roma",
    minSpatialCoh: 0.4,
    vabsOverrideMmYr: null,
    stretchMode: "auto",
    vminOverrideMmYr: null,
    vmaxOverrideMmYr: null,
  });
  const velocityDisplayGenRef = useRef<number>(0);
  const step05DisplayDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingStep05DisplayPatchRef = useRef<{
    colormap?: InsarVelocityColormap;
    minSpatialCoh?: number;
    vabsOverrideMmYr?: number | null;
    stretchMode?: InsarStretchMode;
    vminOverrideMmYr?: number | null;
    vmaxOverrideMmYr?: number | null;
  }>({});
  const clearStep05DisplayDebounce = useCallback(() => {
    if (step05DisplayDebounceRef.current !== null) {
      clearTimeout(step05DisplayDebounceRef.current);
      step05DisplayDebounceRef.current = null;
    }
    pendingStep05DisplayPatchRef.current = {};
  }, []);
  const requestedVelocityDisplayRef = useRef<{
    colormap: InsarVelocityColormap;
    minSpatialCoh: number;
    vabsOverrideMmYr: number | null;
    stretchMode: InsarStretchMode;
    vminOverrideMmYr: number | null;
    vmaxOverrideMmYr: number | null;
  }>({
    colormap: "roma",
    minSpatialCoh: 0.4,
    vabsOverrideMmYr: null,
    stretchMode: "auto",
    vminOverrideMmYr: null,
    vmaxOverrideMmYr: null,
  });
  const activeWorkspaceRef = useRef<string>("");
  useEffect(() => {
    return () => {
      velocityDisplayGenRef.current += 1;
    };
  }, []);

  const [workspaceDir, setWorkspaceDir] = useState<string>("");
  const [networkCoherenceBased, setNetworkCoherenceBased] = useState<boolean>(true);
  const [networkKeepMst, setNetworkKeepMst] = useState<boolean>(true);
  const [inversionWeightFunc, setInversionWeightFunc] = useState<string>("var");
  const [coherenceThresholdText, setCoherenceThresholdText] = useState<string>("0.45");
  const [referenceLalo, setReferenceLalo] = useState<string>("");
  const [unwrapErrorMethod, setUnwrapErrorMethod] =
    useState<Hyp3MintpyUnwrapErrorMethod | "bridging+phase_closure">("no");
  const lastAppliedParamPatchNonceRef = useRef<number>(0);

  useEffect(() => {
    if (!onStep04ParamsChange) return;
    const normalizedUnwrap: Hyp3MintpyUnwrapErrorMethod =
      unwrapErrorMethod === "bridging+phase_closure" ? "bridging_phase_closure" : unwrapErrorMethod;
    onStep04ParamsChange({
      coherenceThreshold: coherenceThresholdText.trim(),
      tropoMethod,
      unwrapErrorMethod: normalizedUnwrap,
      referenceLalo: referenceLalo.trim(),
    });
  }, [coherenceThresholdText, tropoMethod, unwrapErrorMethod, referenceLalo, onStep04ParamsChange]);

  useEffect(() => {
    if (!externalParamPatch) return;
    if (externalParamPatch.nonce === lastAppliedParamPatchNonceRef.current) return;
    lastAppliedParamPatchNonceRef.current = externalParamPatch.nonce;
    const { patch } = externalParamPatch;
    if (typeof patch.coherenceThreshold === "number" && Number.isFinite(patch.coherenceThreshold)) {
      setCoherenceThresholdText(String(patch.coherenceThreshold));
    }
    if (patch.tropoMethod) {
      setTropoMethod(patch.tropoMethod);
    }
    if (patch.unwrapErrorMethod) {
      setUnwrapErrorMethod(patch.unwrapErrorMethod);
    }
    if (typeof patch.referenceLalo === "string") {
      setReferenceLalo(patch.referenceLalo);
    }
  }, [externalParamPatch]);
  const [preparingWorkspace, setPreparingWorkspace] = useState<boolean>(false);
  const [workspaceResult, setWorkspaceResult] = useState<WorkspaceSummaryView | null>(null);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const [workspaceErrorCode, setWorkspaceErrorCode] = useState<string | null>(null);
  const [pipelinePrepDone, setPipelinePrepDone] = useState<boolean>(false);
  const [lastRunElapsedMs, setLastRunElapsedMs] = useState<number | null>(null);
  const [localSafePreflightOpen, setLocalSafePreflightOpen] = useState<boolean>(false);
  const [runStageFailure, setRunStageFailure] = useState<InsarRunStageFailure | null>(null);
  const [runCancelled, setRunCancelled] = useState<boolean>(false);

  // Full MintPy pipeline + result interactive state
  const [runningPipeline, setRunningPipeline] = useState<boolean>(false);
  const [activePipelineWs, setActivePipelineWs] = useState<string>("");
  useEffect(() => {
    activeWorkspaceRef.current = activePipelineWs.trim();
  }, [activePipelineWs]);
  const [pipelineStatus, setPipelineStatus] = useState<InsarPipelineRunStatus | null>(null);
  const [selectedLogStageKey, setSelectedLogStageKey] = useState<string>("workspace_prepare");
  const [pipelineError, setPipelineError] = useState<string | null>(null);
  const [pipelineErrorCode, setPipelineErrorCode] = useState<string | null>(null);
  const [pipelinePrescription, setPipelinePrescription] = useState<InsarErrorPrescription | null>(null);
  const [overviewMeta, setOverviewMeta] = useState<{
    data: MintpyOverviewData;
    batchName: string | null;
    stackId: string;
    workspaceDir: string;
  } | null>(null);
  const overviewMetaRef = useRef<{
    data: MintpyOverviewData;
    batchName: string | null;
    stackId: string;
    workspaceDir: string;
  } | null>(null);
  overviewMetaRef.current = overviewMeta;
  const manifestStacksRef = useRef<IfgStackSummary[]>([]);
  manifestStacksRef.current = manifestStacks;
  const activeBatchNameRef = useRef<string | null>(selectedBatchName);
  activeBatchNameRef.current = selectedBatchName;
  const activeStackIdRef = useRef<string>("");
  const prevSelectedBatchRef = useRef<string | null>(null);
  const prevDeploymentRef = useRef<string | null>(null);
  const workbenchBoundRef = useRef<boolean>(false);
  const prepareOpRef = useRef<number>(0);
  const normalizeWsPath = (s: string | null | undefined): string =>
    (s ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
  const setOverviewData = useCallback(
    (
      next: MintpyOverviewData | null,
      owner?: { batchName: string | null; stackId: string; workspaceDir: string },
    ) => {
      if (!next) {
        overviewMetaRef.current = null;
        setOverviewMeta(null);
        return;
      }
      const nextMeta = {
        data: next,
        batchName: owner ? owner.batchName : null,
        stackId: owner ? owner.stackId : "",
        workspaceDir: normalizeWsPath(owner ? owner.workspaceDir : activeWorkspaceRef.current),
      };
      overviewMetaRef.current = nextMeta;
      setOverviewMeta(nextMeta);
    },
    [],
  );
  const activeWsNorm = normalizeWsPath(activePipelineWs);
  const [pixelData, setPixelData] = useState<MintpyPixelData | null>(null);
  const [correctionsReport, setCorrectionsReport] = useState<MintpyCorrectionsSummary | null>(null);
  const [weatherReport, setWeatherReport] = useState<InsarTransitWeatherReport | null>(null);
  const [stagingEra5, setStagingEra5] = useState<boolean>(false);
  const [era5PlanState, setEra5PlanState] = useState<{
    plan: WeatherPlanQueryResponse;
    isDateEstimate: boolean;
    snapshotKey: string;
  } | null>(null);
  const [stagedEra5Files, setStagedEra5Files] = useState<ParsedStagedEra5File[]>([]);
  const [loadingStagedEra5, setLoadingStagedEra5] = useState<boolean>(false);
  const [gacosRelDirState, setGacosRelDirState] = useState<
    { ok: true; relDir: string } | { ok: false; reason: "outside_workspace" }
  >({ ok: true, relDir: "GACOS" });
  const [era5StageError, setEra5StageError] = useState<string | null>(null);
  const [crosscheckingGacos, setCrosscheckingGacos] = useState<boolean>(false);
  const [gacosCrosscheckResult, setGacosCrosscheckResult] =
    useState<WeatherCrosscheckResponse | null>(null);
  const [gacosCrosscheckError, setGacosCrosscheckError] = useState<string | null>(null);
  const [stagedEra5Notice, setStagedEra5Notice] = useState<string | null>(null);

  const atmosphericSeries = useMemo<readonly InsarAtmosphericEpochPoint[] | null>(() => {
    if (stagedEra5Files.length === 0) return null;
    return stagedEra5Files.map((f) => ({
      epoch_utc: f.epochUtc,
      source: f.providerId,
      zwd_mm: f.zwdMm,
      zhd_mm: f.zhdMm,
      ztd_mm: f.ztdMm,
      los_delay_est_mm: f.losDelayEstMm,
    }));
  }, [stagedEra5Files]);

  const [studyAreaPresets, setStudyAreaPresets] = useState<readonly InsarEmpiricalPresetSpec[]>(
    INSAR_STUDY_AREA_PRESETS_FALLBACK,
  );
  const [selectedPresetId, setSelectedPresetId] = useState<InsarStudyAreaPresetId | null>(null);
  const [selectedRadarBand, setSelectedRadarBand] = useState<InsarRadarBand>("c_band");
  const prevSourceKindRef = useRef<string | null>(null);
  const [solidEarthTides, setSolidEarthTides] = useState<boolean>(false);
  const [stepFuncDate, setStepFuncDate] = useState<string>("");
  const [unwrapErrorRamp, setUnwrapErrorRamp] = useState<"no" | "linear" | "quadratic">("no");
  const [unwrapConnCompMinArea, setUnwrapConnCompMinArea] = useState<number | undefined>(undefined);
  const [unwrapBridgePtsRadius, setUnwrapBridgePtsRadius] = useState<number | undefined>(undefined);
  const [inversionMaskDataset, setInversionMaskDataset] = useState<string>("");
  const [inversionMaskThreshold, setInversionMaskThreshold] = useState<number | undefined>(undefined);
  const [drawerReferencePixel, setDrawerReferencePixel] =
    useState<InsarTimeSeriesReferencePixel | null>(null);
  const [pinnedPixels, setPinnedPixels] = useState<PinnedPixelSeriesInput[]>([]);

  const [corrDeramp, setCorrDeramp] = useState<"no" | "linear" | "quadratic">("linear");
  const [corrTopoRes, setCorrTopoRes] = useState<boolean>(true);
  const [tempCohText, setTempCohText] = useState<string>("0.60");

  useEffect(() => {
    let cancelled = false;
    void listInsarStudyAreaPresets().then((list) => {
      if (!cancelled && list.length > 0) {
        setStudyAreaPresets(list);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const [corrRefLalo, setCorrRefLalo] = useState<string>("auto");
  const [corrRefDate, setCorrRefDate] = useState<string>("auto");
  const [fitModel, setFitModel] = useState<InsarTsFitModel>("linear");
  const [drawerStepDate, setDrawerStepDate] = useState<string>("");
  const [transectStart, setTransectStart] = useState<{ lat: number; lon: number } | null>(null);
  const [transectEnd, setTransectEnd] = useState<{ lat: number; lon: number } | null>(null);
  const [pickingTransectEndpoint, setPickingTransectEndpoint] = useState<"start" | "end" | null>(
    null,
  );
  const [appliedPixelSig, setAppliedPixelSig] = useState<{
    workspaceDir: string;
    condaEnvPath: string | null;
    targetKey: string;
    fitModel: InsarTsFitModel;
    stepDate: string | null;
    compareRefKey: string | null;
  } | null>(null);
  const [lastPickedCoords, setLastPickedCoords] = useState<{ row: number; col: number } | null>(null);
  const pixelQueryTrackerRef = useRef(createInsarMapGenerationTracker());

  const [queryingPixel, setQueryingPixel] = useState<boolean>(false);
  const [applyingCorrections, setApplyingCorrections] = useState<boolean>(false);
  const applyingCorrectionsOpRef = useRef<number>(0);
  const [checkingWeather, setCheckingWeather] = useState<boolean>(false);
  const [exportingFormat, setExportingFormat] = useState<string | null>(null);
  const [lastExportInfo, setLastExportInfo] = useState<{
    format: string;
    output_path: string;
    size_bytes: number;
  } | null>(null);

  const probedOnceRef = useRef<boolean>(false);
  const wasPageActiveRef = useRef<boolean>(false);
  const mountedRef = useRef<boolean>(true);
  const runStartedAtRef = useRef<number | null>(null);
  const unsubPipelineRef = useRef<(() => void) | null>(null);
  const fallbackPollTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const receivedLiveEventRef = useRef<boolean>(false);
  const hydrateGenRef = useRef<number>(0);
  const pipelineRunOpRef = useRef<number>(0);
  const activePipelineRunRef = useRef<{
    opId: number;
    workspaceDir: string;
    projectId: string | null;
  } | null>(null);
  const weatherOpRef = useRef<number>(0);
  const era5StageOpRef = useRef<number>(0);
  const stagedLoadGenRef = useRef<number>(0);
  const gacosCrosscheckOpRef = useRef<number>(0);
  const exportOpRef = useRef<number>(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      prepareOpRef.current += 1;
      unsubPipelineRef.current?.();
      unsubPipelineRef.current = null;
      if (fallbackPollTimerRef.current) {
        clearInterval(fallbackPollTimerRef.current);
        fallbackPollTimerRef.current = null;
      }
    };
  }, []);
  const jobsRef = useRef(jobs);
  jobsRef.current = jobs;

  const jobsDownloadSig = useMemo(
    () =>
      jobs
        .map((j) => `${j.job.job_id}:${Object.keys(j.local_downloads).length}`)
        .join("|"),
    [jobs],
  );

  const refreshManifest = useCallback(async (): Promise<IfgStackSummary[]> => {
    const canQueryManifest =
      isTauriDesktopHost() || hasIfgManifestTestAdapterForTests();
    if (!canQueryManifest) {
      setUsingBridgeFallback(true);
      const synth = buildSyntheticStacksFromJobs(jobsRef.current, deployment);
      setManifestStacks(synth);
      setHasLoadedManifestOnce(true);
      return synth;
    }
    setUsingBridgeFallback(false);
    setLoadingManifest(true);
    setManifestError(null);
    setManifestErrorCode(null);
    try {
      const resp = await ifgManifestList();
      setManifestStacks(resp.stacks);
      setHasLoadedManifestOnce(true);
      return resp.stacks;
    } catch (err) {
      setManifestErrorCode(extractInsarErrorCode(err));
      setManifestError(extractHyp3ErrorMessage(err));
      return [];
    } finally {
      setLoadingManifest(false);
    }
  }, [deployment]);

  useEffect(() => {
    if (!active && !pageActive && !usingBridgeFallback) return;
    void refreshManifest();
  }, [active, pageActive, jobsDownloadSig, refreshManifest, usingBridgeFallback]);

  // Hidden on Steps 01/02: still refresh on a real download-signature change
  // once the manifest was loaded at least once, so Step 03's badge updates
  // live after Step 02 downloads complete.
  const lastHiddenManifestSigRef = useRef<string | null>(jobsDownloadSig);
  useEffect(() => {
    const prevSig = lastHiddenManifestSigRef.current;
    lastHiddenManifestSigRef.current = jobsDownloadSig;
    if (active || pageActive || usingBridgeFallback) return;
    if (!hasLoadedManifestOnce || prevSig === jobsDownloadSig) return;
    void refreshManifest();
  }, [active, pageActive, hasLoadedManifestOnce, jobsDownloadSig, refreshManifest, usingBridgeFallback]);

  useEffect(() => {
    if (!hasLoadedManifestOnce || loadingManifest) return;
    if (manifestStacks.length === 0) {
      if (selectedBatchName !== null) {
        onSelectBatchName(null);
      }
      return;
    }
    if (
      !selectedBatchName ||
      !manifestStacks.some((s) => s.stack_id === selectedBatchName || s.name === selectedBatchName)
    ) {
      onSelectBatchName(manifestStacks[0].stack_id);
    }
  }, [hasLoadedManifestOnce, loadingManifest, manifestStacks, onSelectBatchName, selectedBatchName]);

  useEffect(() => {
    const prevBatch = prevSelectedBatchRef.current;
    const prevDep = prevDeploymentRef.current;
    prevSelectedBatchRef.current = selectedBatchName;
    prevDeploymentRef.current = deployment;
    const deploymentChanged = prevDep !== null && prevDep !== deployment;
    // Initial Classic auto-select (null -> A) after manifest loading must NOT wipe
    // an active or hydrating Workbench workspace.
    const isClassicNullToStack =
      !deploymentChanged &&
      prevBatch === null &&
      selectedBatchName !== null &&
      (workbenchBoundRef.current ||
        activeWorkspaceRef.current !== "" ||
        overviewMetaRef.current?.batchName === null);
    if (isClassicNullToStack) {
      return;
    }
    setWorkspaceDir("");
    const batchChanged =
      deploymentChanged || (prevBatch !== null && prevBatch !== selectedBatchName);
    if (batchChanged) {
      workbenchBoundRef.current = false;
      hydrateGenRef.current += 1;
      pipelineRunOpRef.current += 1;
      prepareOpRef.current += 1;
      activePipelineRunRef.current = null;
      unsubPipelineRef.current?.();
      unsubPipelineRef.current = null;
      if (fallbackPollTimerRef.current) {
        clearInterval(fallbackPollTimerRef.current);
        fallbackPollTimerRef.current = null;
      }
      setRunningPipeline(false);
      setPreparingWorkspace(false);
    }
    activeWorkspaceRef.current = "";
    setActivePipelineWs("");
    setPipelineStatus(null);
    setPixelData(null);
    setWorkspaceResult(null);
    setWorkspaceError(null);
    setWorkspaceErrorCode(null);
    setPipelinePrepDone(false);
    setLastRunElapsedMs(null);
    setRunStageFailure(null);
    setRunCancelled(false);
    lastSyncedNisarParamsRef.current = null;
    setNisarApplyIono(true);
    setNisarFrequency("A");
    setNisarPolarization("AUTO");
    setDrawerReferencePixel(null);
    setPinnedPixels([]);
    setTransectStart(null);
    setTransectEnd(null);
    setPickingTransectEndpoint(null);
    setDrawerStepDate("");
    setAppliedPixelSig(null);
    setQueryingPixel(false);
    era5StageOpRef.current += 1;
    stagedLoadGenRef.current += 1;
    gacosCrosscheckOpRef.current += 1;
    setStagingEra5(false);
    setEra5PlanState(null);
    setStagedEra5Files([]);
    setLoadingStagedEra5(false);
    setGacosRelDirState({ ok: true, relDir: "GACOS" });
    setEra5StageError(null);
    setCrosscheckingGacos(false);
    setGacosCrosscheckResult(null);
    setGacosCrosscheckError(null);
    setStagedEra5Notice(null);
    pixelQueryTrackerRef.current.resetOverlay();
    setOverviewData(null);
    setCorrectionsReport(null);
  }, [selectedBatchName, deployment]);

  const activeStack = useMemo(
    () =>
      manifestStacks.find(
        (s) => s.stack_id === selectedBatchName || s.name === selectedBatchName,
      ) ??
      manifestStacks[0] ??
      null,
    [manifestStacks, selectedBatchName],
  );
  useEffect(() => {
    activeStackIdRef.current = activeStack?.stack_id ?? "";
  }, [activeStack?.stack_id]);

  const activeStackId = activeStack?.stack_id ?? "";
  // Separate Workbench/hydrated workspace ownership (`batchName === null`) from Classic
  // batch selection (`selectedBatchName`) so Workbench workspace /B never gets blanked
  // or mislabeled by Classic's unrelated selection A.
  const isWorkbenchBoundView =
    overviewMeta !== null &&
    overviewMeta.workspaceDir === activeWsNorm &&
    overviewMeta.batchName === null;
  const effectiveStack = isWorkbenchBoundView && activeWsNorm
    ? (manifestStacks.find((s) => normalizeWsPath(s.workspace_dir) === activeWsNorm) ??
        (overviewMeta.stackId !== ""
          ? (manifestStacks.find((s) => s.stack_id === overviewMeta.stackId) ?? null)
          : null))
    : activeStack;
  const effectiveStackOwnsCurrentWs = Boolean(
    effectiveStack &&
      (!activeWsNorm
        ? !workspaceResult || workspaceResult.stack_id === effectiveStack.stack_id
        : normalizeWsPath(effectiveStack.workspace_dir) === activeWsNorm ||
          Boolean(
            workspaceResult &&
              workspaceResult.stack_id === effectiveStack.stack_id &&
              normalizeWsPath(workspaceResult.workspace_dir) === activeWsNorm,
          )),
  );
  const overviewData =
    overviewMeta &&
    overviewMeta.workspaceDir === activeWsNorm &&
    (overviewMeta.batchName !== null
      ? overviewMeta.batchName === selectedBatchName &&
        (overviewMeta.stackId === "" || overviewMeta.stackId === activeStackId)
      : !effectiveStack ||
        overviewMeta.stackId === "" ||
        overviewMeta.stackId === effectiveStack.stack_id)
      ? overviewMeta.data
      : null;

  const executedTropo = useMemo<Hyp3MintpyTropoMethod | null>(
    () =>
      resolveExecutedTroposphere(
        overviewData?.provenance?.troposphere,
        pipelineStatus,
        undefined,
        correctionsReport?.troposphere,
      ),
    [
      correctionsReport?.troposphere,
      overviewData?.provenance?.troposphere,
      pipelineStatus,
    ],
  );
  const step05TropoUnknown = Boolean(pipelineStatus && !executedTropo);
  const step05EffectiveTropo: Hyp3MintpyTropoMethod =
    pipelineStatus && executedTropo ? executedTropo : tropoMethod;

  const activeSourceKind = activeStack?.source_kind ?? null;
  const handleChangeRadarBand = useCallback(
    (nextBand: InsarRadarBand) => {
      // Mark the currently rendered source kind as synced so a still-pending
      // passive effect for this stack cannot overwrite the user's explicit choice.
      prevSourceKindRef.current = activeSourceKind;
      setSelectedRadarBand(nextBand);
    },
    [activeSourceKind],
  );
  const handleSelectStudyAreaPreset = useCallback(
    (preset: InsarEmpiricalPresetSpec, band?: InsarRadarBand) => {
      const effectiveBand: InsarRadarBand =
        band ?? (activeSourceKind === "nisar_gunw" ? "l_band" : "c_band");
      const effective = getEffectivePresetMintPyForBand(preset, effectiveBand);
      const toRamp = (raw: string): "no" | "linear" | "quadratic" =>
        raw === "linear" || raw === "quadratic" ? raw : "no";
      prevSourceKindRef.current = activeSourceKind;
      setSelectedRadarBand(effectiveBand);
      setSelectedPresetId(preset.id);
      setCoherenceThresholdText(String(effective.networkMinCoherence));
      setUnwrapErrorMethod(effective.unwrapErrorMethod as Hyp3MintpyUnwrapErrorMethod);
      setTropoMethod(effective.tropoMethod as Hyp3MintpyTropoMethod);
      setInversionWeightFunc(effective.inversionWeightFunc);
      setInversionMaskDataset(effective.inversionMaskDataset);
      setInversionMaskThreshold(effective.inversionMaskThreshold);
      setSolidEarthTides(effective.solidEarthTides);
      setCorrDeramp(toRamp(effective.deramp));
      setCorrTopoRes(effective.topographicResidual);
      setStepFuncDate("");
      setUnwrapErrorRamp(toRamp(effective.unwrapErrorRamp));
      setUnwrapBridgePtsRadius(effective.unwrapErrorBridgePtsRadius);
      setUnwrapConnCompMinArea(effective.unwrapConnCompMinArea);
      setTempCohText(String(effective.minTempCoh));
      if (activeSourceKind === "nisar_gunw") {
        setNisarApplyIono(effective.ionosphericDelayMethod !== "no");
      }
    },
    [activeSourceKind],
  );

  useEffect(() => {
    if (prevSourceKindRef.current === activeSourceKind) {
      return;
    }
    prevSourceKindRef.current = activeSourceKind;
    const nextBand: InsarRadarBand =
      activeSourceKind === "nisar_gunw" ? "l_band" : "c_band";
    setSelectedRadarBand(nextBand);
    if (!selectedPresetId) return;
    const preset = studyAreaPresets.find((p) => p.id === selectedPresetId);
    if (!preset) return;
    const effective = getEffectivePresetMintPyForBand(preset, nextBand);
    const toRamp = (raw: string): "no" | "linear" | "quadratic" =>
      raw === "linear" || raw === "quadratic" ? raw : "no";
    setInversionMaskDataset(effective.inversionMaskDataset);
    setUnwrapConnCompMinArea(effective.unwrapConnCompMinArea);
    setTempCohText(String(effective.minTempCoh));
    setUnwrapErrorRamp(toRamp(effective.unwrapErrorRamp));
    if (activeSourceKind === "nisar_gunw") {
      setNisarApplyIono(effective.ionosphericDelayMethod !== "no");
    }
  }, [activeSourceKind, selectedPresetId, studyAreaPresets]);

  // WS2: derive true readiness from layer completeness, not from a stack name.
  // A named stack with missing/incomplete/corrupt layers is not ready; a valid
  // imported stack reports its real pair/epoch counts (never a hard-coded 0).
  const effectiveStackEpochCount = effectiveStack?.epoch_dates.length ?? 0;
  const effectiveStackPairCount = effectiveStack
    ? Math.max(effectiveStack.products.length, effectiveStack.product_count)
    : 0;
  const effectiveStackReady = Boolean(
    effectiveStack &&
      effectiveStack.mintpy_ready &&
      effectiveStack.incomplete_layer_count === 0 &&
      effectiveStack.corrupt_count === 0 &&
      effectiveStack.missing_path_count === 0 &&
      effectiveStackEpochCount >= 2 &&
      effectiveStackPairCount > 0,
  );

  const runProbe = useCallback(async () => {
    setProbingEnv(true);
    try {
      const report = inspectExternalGisOverride
        ? await inspectExternalGisOverride()
        : await inspectExternalGis(true);
      setGisReport(report);
      const envs = report?.conda_environments ?? [];
      if (envs.length > 0) {
        const pref = report?.prefs?.preferred_conda_env?.trim();
        const preferredMatch = pref
          ? envs.find((e) => e.id === pref || e.name === pref || e.env_prefix === pref)
          : undefined;
        const mintpyMatch = envs.find((e) =>
          (e.geo_packages ?? []).some((p) => p.toLowerCase() === "mintpy")
        );
        const chosen = preferredMatch ?? mintpyMatch ?? envs[0];
        if (chosen) {
          setSelectedCondaPrefix((prev) => {
            if (prev && envs.some((e) => e.env_prefix === prev)) return prev;
            return chosen.env_prefix;
          });
        }
      }
    } catch {
      setGisReport(null);
    } finally {
      setProbingEnv(false);
    }
  }, [inspectExternalGisOverride]);

  const detectedPackages = useMemo(() => {
    const set = new Set<string>();
    for (const env of gisReport?.conda_environments ?? []) {
      for (const pkg of env.geo_packages ?? []) {
        set.add(pkg.toLowerCase());
      }
    }
    return set;
  }, [gisReport]);

  const condaEnvs = gisReport?.conda_environments ?? [];

  const effectiveCondaPrefix = useMemo(() => {
    const explicit = selectedCondaPrefix.trim();
    if (explicit) return explicit;
    const mintpyEnv = condaEnvs.find((e) =>
      (e.geo_packages ?? []).some((p) => p.toLowerCase() === "mintpy")
    );
    return mintpyEnv?.env_prefix ?? condaEnvs[0]?.env_prefix ?? null;
  }, [condaEnvs, selectedCondaPrefix]);

  const activeCondaEnvInfo = useMemo(
    () =>
      condaEnvs.find((e) => e.env_prefix === effectiveCondaPrefix) ??
      condaEnvs.find((e) =>
        (e.geo_packages ?? []).some((p) => p.toLowerCase() === "mintpy")
      ) ??
      null,
    [condaEnvs, effectiveCondaPrefix]
  );

  const hasMintpy = useMemo(() => {
    if (activeCondaEnvInfo) {
      return (activeCondaEnvInfo.geo_packages ?? []).some(
        (p) => p.toLowerCase() === "mintpy"
      );
    }
    return detectedPackages.has("mintpy");
  }, [activeCondaEnvInfo, detectedPackages]);

  useEffect(() => {
    if (!pageActive) {
      wasPageActiveRef.current = false;
      return;
    }
    const firstProbe = !probedOnceRef.current;
    const returningWhileMissing =
      !wasPageActiveRef.current && probedOnceRef.current && !hasMintpy;
    wasPageActiveRef.current = true;
    if (firstProbe) {
      probedOnceRef.current = true;
      void runProbe();
    } else if (returningWhileMissing) {
      void runProbe();
    }
  }, [pageActive, runProbe, hasMintpy]);

  const resultMetaText = useMemo(() => {
    if (!overviewData?.shape || overviewData.shape.length < 2) return null;
    return t("panels.hyp3.workflowStep05ReadyMeta", {
      rows: String(overviewData.shape[0]),
      cols: String(overviewData.shape[1]),
      epochs: String(overviewData.dates?.length ?? 0),
    });
  }, [overviewData?.dates?.length, overviewData?.shape, t]);

  useEffect(() => {
    const effectiveState = resolveInsarEffectiveRunState({
      runningPipeline,
      pipelineState: pipelineStatus?.state ?? null,
      runStageFailure,
      runCancelled,
    });
    onRuntimeStatusChange?.({
      mintpyReady: hasMintpy,
      envLabel:
        activeCondaEnvInfo?.name ||
        (hasMintpy ? t("panels.hyp3.inversionEnvReady") : t("panels.hyp3.inversionEnvMissing")),
      probing: probingEnv,
      stackCount: hasLoadedManifestOnce ? manifestStacks.length : null,
      activeStackName: effectiveStack?.name ?? null,
      pipelineState: effectiveState === "idle" ? null : effectiveState,
      hasResults: Boolean(overviewData && activePipelineWs),
      resultMeta: resultMetaText,
      activeError: pipelinePrescription?.summary ?? pipelineError ?? manifestError ?? workspaceError ?? null,
      activeErrorCode:
        pipelinePrescription?.code ??
        (pipelineError
          ? pipelineErrorCode
          : manifestError
            ? manifestErrorCode
            : workspaceError
              ? workspaceErrorCode
              : null),
      stackReady: effectiveStackReady,
      epochCount: effectiveStackEpochCount,
      pairCount: effectiveStackPairCount,
      currentStep: pipelineStatus?.current_step ?? null,
      stageRecords: (pipelineStatus?.stages ?? []).map((stage) => ({
        step: stage.step,
        status: stage.status,
      })),
      modeQuality: selectCanonicalInsarModeQuality(
        overviewData?.mode_quality,
        correctionsReport?.mode_quality,
        pipelineStatus?.mode_quality,
      ),
      workspaceDir: activePipelineWs || null,
      mintpyDir: pipelineStatus?.mintpy_dir ?? null,
      previewPngDataUrl: overviewData?.preview_png_data_url ?? null,
      overviewStats: overviewData?.stats ?? null,
      // Bind rendered colorbar strictly to the returned PNG colormap.
      velocityColormap: normalizeVelocityColormap(overviewData?.colormap ?? velocityColormap),
      velocityMinSpatialCoh:
        overviewData?.stats?.applied_min_spatial_coh ?? velocityMinSpatialCoh,
      velocityVabsOverride:
        overviewData?.stats?.vabs_override_mm_yr !== undefined
          ? (overviewData.stats.vabs_override_mm_yr ?? null)
          : velocityVabsOverride,
      velocityStretchMode:
        overviewData?.stats?.stretch_mode === "asymmetric"
          ? "asymmetric"
          : overviewData?.stats?.stretch_mode === "symmetric"
            ? "symmetric"
            : overviewData?.stats?.stretch_mode === "auto"
              ? "auto"
              : velocityStretchMode,
      velocityVminOverride:
        overviewData?.stats?.display_vmin_mm_yr !== undefined
          ? (overviewData.stats.display_vmin_mm_yr ?? null)
          : velocityVminOverride,
      velocityVmaxOverride:
        overviewData?.stats?.display_vmax_mm_yr !== undefined
          ? (overviewData.stats.display_vmax_mm_yr ?? null)
          : velocityVmaxOverride,
      requestedVelocityColormap: requestedDisplayState.colormap,
      requestedVelocityStretchMode: requestedDisplayState.stretchMode,
      requestedVelocityVabsOverride: requestedDisplayState.vabsOverrideMmYr,
      requestedVelocityVminOverride: requestedDisplayState.vminOverrideMmYr,
      requestedVelocityVmaxOverride: requestedDisplayState.vmaxOverrideMmYr,
      condaEnvPath: effectiveCondaPrefix,
      referenceLat: overviewData?.reference_lat ?? null,
      referenceLon: overviewData?.reference_lon ?? null,
      activeVelocityFile: overviewData?.provenance?.active_velocity_file ?? null,
      deformationTifPath:
        lastExportInfo?.format === "geotiff" ? lastExportInfo.output_path : null,
      logsTail: pipelineStatus?.logs_tail ?? [],
      logsByStep: pipelineStatus?.logs_by_step ?? [],
      runId: pipelineStatus?.run_id ?? null,
    });
  }, [
    activeCondaEnvInfo?.name,
    activePipelineWs,
    effectiveStack?.name,
    effectiveStackEpochCount,
    effectiveStackPairCount,
    effectiveStackReady,
    correctionsReport?.mode_quality,
    hasMintpy,
    manifestError,
    manifestErrorCode,
    hasLoadedManifestOnce,
    manifestStacks.length,
    onRuntimeStatusChange,
    overviewData,
    overviewData?.mode_quality,
    pipelineError,
    pipelineErrorCode,
    pipelinePrescription?.code,
    pipelinePrescription?.summary,
    pipelineStatus?.current_step,
    velocityColormap,
    velocityMinSpatialCoh,
    velocityVabsOverride,
    velocityStretchMode,
    velocityVminOverride,
    velocityVmaxOverride,
    requestedDisplayState,
    effectiveCondaPrefix,
    lastExportInfo,
    pipelineStatus?.mintpy_dir,
    pipelineStatus?.stages,
    pipelineStatus?.state,
    pipelineStatus?.mode_quality,
    pipelineStatus?.logs_tail,
    pipelineStatus?.logs_by_step,
    pipelineStatus?.run_id,
    probingEnv,
    resultMetaText,
    runCancelled,
    runStageFailure,
    runningPipeline,
    t,
    workspaceError,
    workspaceErrorCode,
  ]);

  const importFolderPath = async (rawPath: string) => {
    const trimmed = rawPath.trim();
    if (!trimmed) return;
    setImportingLocal(true);
    setManifestError(null);
    setManifestErrorCode(null);
    try {
      const summary = await ifgManifestImportLocalDir({
        dir_path: trimmed,
        conda_env_path: effectiveCondaPrefix,
      });
      setManifestStacks((prev) => {
        const rest = prev.filter((s) => s.stack_id !== summary.stack_id);
        return [summary, ...rest];
      });
      onSelectBatchName(summary.stack_id);
      onStackOrWorkspaceBound?.({ stackId: summary.stack_id });
      onManifestChanged?.();
      setImportDirText("");
      setImportPanelOpen(false);
      emitTopToast({
        tone: "success",
        text: t("panels.hyp3.manifestImportSuccess", {
          name: summary.name,
          ready: String(summary.ready_product_count),
          total: String(summary.product_count),
        }),
      });
    } catch (err) {
      setManifestErrorCode(extractInsarErrorCode(err));
      setManifestError(extractHyp3ErrorMessage(err));
    } finally {
      setImportingLocal(false);
    }
  };

  const handleBrowseLocalManifestDir = async () => {
    const picked = await pickDirectory(t("panels.hyp3.manifestImportBtn"));
    if (picked?.ok && picked.path) {
      setImportDirText(picked.path);
      await importFolderPath(picked.path);
    }
  };

  const handleVerifyStack = async (stack: IfgStackSummary) => {
    setVerifyingStackId(stack.stack_id);
    setManifestError(null);
    setManifestErrorCode(null);
    try {
      const updated = await ifgManifestVerifyStack({
        stack_id: stack.stack_id,
        check_checksums: true,
        conda_env_path: effectiveCondaPrefix,
      });
      setManifestStacks((prev) =>
        prev.map((s) => (s.stack_id === updated.stack_id ? updated : s)),
      );
      onManifestChanged?.();
      emitTopToast({
        tone: updated.mintpy_ready ? "success" : "danger",
        text: t("panels.hyp3.manifestVerifyDone", { name: updated.name }),
      });
    } catch (err) {
      setManifestErrorCode(extractInsarErrorCode(err));
      setManifestError(extractHyp3ErrorMessage(err));
    } finally {
      setVerifyingStackId(null);
    }
  };

  const handleRemoveStack = async (stack: IfgStackSummary) => {
    setRemovingStackId(stack.stack_id);
    setManifestError(null);
    setManifestErrorCode(null);
    try {
      await ifgManifestRemoveStack(stack.stack_id);
      setManifestStacks((prev) => prev.filter((s) => s.stack_id !== stack.stack_id));
      onManifestChanged?.();
      emitTopToast({
        tone: "neutral",
        text: t("panels.hyp3.manifestRemoveDone", { name: stack.name }),
      });
    } catch (err) {
      setManifestErrorCode(extractInsarErrorCode(err));
      setManifestError(extractHyp3ErrorMessage(err));
    } finally {
      setRemovingStackId(null);
    }
  };

  const handleBrowseWorkspaceDir = async () => {
    const picked = await pickDirectory(t("panels.hyp3.inversionWorkspaceDirLabel"));
    if (picked?.ok && picked.path) {
      setWorkspaceDir(picked.path);
    }
  };

  const prepareActiveStackWorkspace = async (
    explicitStack?: IfgStackSummary | null,
    overrideParams?: Record<string, unknown>,
    overrideWorkspaceDir?: string | null,
  ): Promise<WorkspaceSummaryView> => {
    const targetStack = explicitStack ?? activeStack;
    if (!targetStack) {
      throw new Error(t("panels.hyp3.inversionNoBatchSelectedHint"));
    }
    const wsTarget =
      overrideWorkspaceDir !== undefined
        ? overrideWorkspaceDir?.trim() || null
        : workspaceDir.trim() || null;
    const parsedCoh =
      typeof overrideParams?.network_min_coherence === "number"
        ? overrideParams.network_min_coherence
        : Number.parseFloat(coherenceThresholdText.trim());
    const cohVal =
      Number.isFinite(parsedCoh) && parsedCoh > 0 && parsedCoh <= 1 ? parsedCoh : null;
    const rawUnwrap =
      typeof overrideParams?.unwrap_error_method === "string" &&
      overrideParams.unwrap_error_method.trim()
        ? overrideParams.unwrap_error_method.trim()
        : unwrapErrorMethod;
    const hyp3Unwrap: Hyp3MintpyUnwrapErrorMethod =
      rawUnwrap === "bridging+phase_closure" || rawUnwrap === "bridging_phase_closure"
        ? "bridging_phase_closure"
        : (rawUnwrap as Hyp3MintpyUnwrapErrorMethod);
    const effTropo = (
      typeof overrideParams?.tropo_method === "string" && overrideParams.tropo_method.trim()
        ? overrideParams.tropo_method.trim()
        : tropoMethod
    ) as Hyp3MintpyTropoMethod;
    const effRefLalo =
      typeof overrideParams?.reference_lalo === "string"
        ? overrideParams.reference_lalo.trim() || null
        : referenceLalo.trim() || null;

    if (usingBridgeFallback && !hasIfgManifestTestAdapterForTests()) {
      const res = await hyp3PrepareMintpyWorkspace({
        deployment,
        batch_name: targetStack.name,
        workspace_dir: wsTarget,
        use_gacos: effTropo === "gacos",
        tropo_method: effTropo,
        unwrap_error_method: hyp3Unwrap,
        coherence_threshold: cohVal,
        reference_lalo: effRefLalo,
      });
      return {
        stack_id: targetStack.stack_id,
        effective_input_dir: res.workspace_dir,
        workspace_dir: res.workspace_dir,
        unpacked_pair_count: res.unpacked_pair_count,
        total_pair_count: res.total_pair_count,
        valid_bperp_count: res.valid_bperp_count,
        generated_files: res.generated_files,
        warnings: res.warnings,
      };
    }
    const res = await ifgManifestPrepareWorkspace({
      stack_id: targetStack.stack_id,
      workspace_dir: wsTarget,
      use_gacos: effTropo === "gacos",
      tropo_method: effTropo,
      unwrap_error_method: hyp3Unwrap,
      coherence_threshold: cohVal,
      reference_lalo: effRefLalo,
    });
    setManifestStacks((prev) =>
      prev.map((s) =>
        s.stack_id === targetStack.stack_id
          ? { ...s, workspace_dir: res.workspace_dir }
          : s,
      ),
    );
    return res;
  };

  const capturePrepareToken = (fromWorkbench = false, requestedStackId?: string) => ({
    opId: ++prepareOpRef.current,
    prepareGen: hydrateGenRef.current,
    prepareBatch: activeBatchNameRef.current,
    prepareActiveStackId: activeStackIdRef.current,
    fromWorkbench,
    requestedStackId,
  });
  const isPrepareTokenCurrent = (
    tok: {
      opId: number;
      prepareGen: number;
      prepareBatch: string | null;
      prepareActiveStackId: string;
      fromWorkbench: boolean;
      requestedStackId?: string;
    },
    resolvedStackId?: string,
  ) => {
    if (
      !mountedRef.current ||
      hydrateGenRef.current !== tok.prepareGen ||
      prepareOpRef.current !== tok.opId
    ) {
      return false;
    }
    if (tok.fromWorkbench) {
      if (tok.requestedStackId !== undefined && resolvedStackId !== undefined) {
        return resolvedStackId === tok.requestedStackId;
      }
      return true;
    }
    return (
      (tok.prepareBatch === null || activeBatchNameRef.current === tok.prepareBatch) &&
      (tok.prepareActiveStackId === "" ||
        activeStackIdRef.current === tok.prepareActiveStackId)
    );
  };

  const handlePrepareWorkspace = async (
    explicitStack?: IfgStackSummary | null,
    capturedToken?: {
      opId: number;
      prepareGen: number;
      prepareBatch: string | null;
      prepareActiveStackId: string;
      fromWorkbench: boolean;
      requestedStackId?: string;
    },
  ) => {
    const targetStack = explicitStack ?? activeStack;
    if (!targetStack) return;
    const token = capturedToken ?? capturePrepareToken(false, targetStack.stack_id);
    if (!isPrepareTokenCurrent(token, targetStack.stack_id)) return;
    setPreparingWorkspace(true);
    setWorkspaceError(null);
    setWorkspaceErrorCode(null);
    try {
      const res = await prepareActiveStackWorkspace(targetStack);
      if (!isPrepareTokenCurrent(token, targetStack.stack_id)) return;
      setWorkspaceResult(res);
      setPipelinePrepDone(true);
      onStackOrWorkspaceBound?.({
        stackId: res.stack_id ?? targetStack.stack_id,
        workspaceDir: res.workspace_dir,
      });
      onManifestChanged?.();
      emitTopToast({
        tone: "success",
        text: t("panels.hyp3.inversionWorkspaceSuccess", {
          count: String(res.unpacked_pair_count),
        }),
      });
    } catch (err) {
      if (!isPrepareTokenCurrent(token, targetStack.stack_id)) return;
      setWorkspaceErrorCode(extractInsarErrorCode(err));
      setWorkspaceError(extractHyp3ErrorMessage(err));
    } finally {
      if (mountedRef.current && prepareOpRef.current === token.opId) {
        setPreparingWorkspace(false);
      }
    }
  };

  const activeTsTarget = useMemo(
    () =>
      resolveAuthorizedTsTargetWithMovedFallback(
        activePipelineWs || workspaceDir,
        pipelineStatus?.mintpy_dir,
        registeredWorkspaceRoots,
        { allowMovedAbsoluteFallback: Boolean(overviewData) },
      ),
    [
      activePipelineWs,
      overviewData,
      pipelineStatus?.mintpy_dir,
      registeredWorkspaceRoots,
      workspaceDir,
    ],
  );
  const activeMintpyRelDir = activeTsTarget?.mintpy_rel_dir ?? null;

  const cfGridAuthorizedWorkspaceDirs = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    const push = (raw: string | null | undefined) => {
      const trimmed = raw?.trim();
      if (!trimmed || seen.has(trimmed)) return;
      seen.add(trimmed);
      out.push(trimmed);
    };
    push(activeTsTarget?.workspace_dir);
    push(activePipelineWs);
    push(workspaceDir);
    if (registeredWorkspaceRoots) {
      for (const r of registeredWorkspaceRoots) push(r);
    }
    return out;
  }, [activePipelineWs, activeTsTarget?.workspace_dir, registeredWorkspaceRoots, workspaceDir]);

  const cfGridResolvedWorkspaceDir = cfGridAuthorizedWorkspaceDirs[0] ?? null;

  const insarRootsSig = `${cfGridResolvedWorkspaceDir ?? ""}::${cfGridAuthorizedWorkspaceDirs.join("\0")}`;
  const prevInsarRootsSigRef = useRef<string | null>(null);
  useEffect(() => {
    if (!onInsarWorkspaceRootsChange) return;
    if (prevInsarRootsSigRef.current === insarRootsSig) return;
    prevInsarRootsSigRef.current = insarRootsSig;
    onInsarWorkspaceRootsChange(cfGridAuthorizedWorkspaceDirs, cfGridResolvedWorkspaceDir);
  }, [
    cfGridAuthorizedWorkspaceDirs,
    cfGridResolvedWorkspaceDir,
    insarRootsSig,
    onInsarWorkspaceRootsChange,
  ]);

  const handleSelectCfGridInspectSource = useCallback(
    (sel: CfGridInspectSelection | null) => {
      if (!cfGridInspection) return;
      if (sel && sel.source.kind === "cf_grid") {
        cfGridInspection.selectTarget({
          workspaceDir: sel.workspaceDir,
          cfGridRelPath: sel.source.cfGridRelPath,
          layerId: sel.layerId,
          ownerContext: "insar",
          displayName: sel.entry?.display_name,
          entry: sel.entry,
          overlay: sel.overlay,
        });
      } else {
        cfGridInspection.selectTarget(null);
      }
    },
    [cfGridInspection],
  );

  const handleRequestCfTransectPick = useCallback(
    (endpoint: "start" | "end" | null) => {
      if (!cfGridInspection) return;
      cfGridInspection.setPickingTransectEndpoint(endpoint);
      if (endpoint !== null && onNavigateToMap) {
        onNavigateToMap();
      }
    },
    [cfGridInspection, onNavigateToMap],
  );

  // Pre-populate drawerStepDate from Step 04 stepFuncDate when empty.
  useEffect(() => {
    if (drawerStepDate.trim().length > 0) return;
    const seed = extractFirstValidStepDate(stepFuncDate);
    if (seed) {
      setDrawerStepDate(seed);
    }
  }, [drawerStepDate, stepFuncDate]);

  // Cancel active transect endpoint pick whenever leaving Step 05 or unmounting.
  useEffect(() => {
    if (currentStep !== "05" && pickingTransectEndpoint !== null) {
      setPickingTransectEndpoint(null);
    }
  }, [currentStep, pickingTransectEndpoint]);

  useEffect(() => {
    return () => {
      setPickingTransectEndpoint(null);
    };
  }, []);

  const queryPreferredPoint = useCallback(
    async (
      wsPath: string,
      target: { row?: number; col?: number; lat?: number; lon?: number },
      model: InsarTsFitModel,
      stepDateOverride?: string,
      refOverride?: InsarTimeSeriesReferencePixel | null,
    ): Promise<MintpyPixelData> => {
      const normalizedStep =
        model === "linear_step"
          ? normalizeYyyyMmDd(stepDateOverride ?? drawerStepDate)
          : null;
      // Avoid crashing with MISSING_STEP_DATE while awaiting a valid step date.
      const effectiveModel: InsarTsFitModel =
        model === "linear_step" && !normalizedStep ? "linear" : model;
      const tsTarget = resolveAuthorizedTsTargetWithMovedFallback(
        wsPath,
        pipelineStatus?.mintpy_dir,
        registeredWorkspaceRoots,
        { allowMovedAbsoluteFallback: Boolean(overviewData) },
      );
      const effectiveRef = refOverride === undefined ? drawerReferencePixel : refOverride;
      const compareRefParams =
        effectiveRef && isFiniteNumber(effectiveRef.lat) && isFiniteNumber(effectiveRef.lon)
          ? {
              compare_ref_lat: effectiveRef.lat,
              compare_ref_lon: effectiveRef.lon,
            }
          : {};
      const useCoSourced =
        tsTarget !== null &&
        (hasInsarTsTestAdapter() ||
          effectiveModel === "linear_step" ||
          (await isInsarTsDesktopRuntimeAvailable()));
      if (useCoSourced && tsTarget) {
        try {
          return (await insarTsQueryPoint({
            workspace_dir: tsTarget.workspace_dir,
            conda_env_path: effectiveCondaPrefix,
            mintpy_rel_dir: tsTarget.mintpy_rel_dir,
            ...target,
            fit_model: effectiveModel,
            ...(effectiveModel === "linear_step" && normalizedStep
              ? { step_date: normalizedStep }
              : {}),
            ...compareRefParams,
          })) as MintpyPixelData;
        } catch (err) {
          // Workspace confinement, authorization, and symlink rejections are terminal:
          // never fall back to the legacy pixel reader on security denials.
          throw err;
        }
      }
      return (await insarMintpyQueryPixel({
        workspace_dir: wsPath,
        conda_env_path: effectiveCondaPrefix,
        ...target,
        fit_model: effectiveModel === "linear_seasonal" ? "linear_seasonal" : "linear",
      })) as unknown as MintpyPixelData;
    },
    [
      drawerReferencePixel,
      drawerStepDate,
      effectiveCondaPrefix,
      overviewData,
      pipelineStatus?.mintpy_dir,
      registeredWorkspaceRoots,
    ],
  );

  const loadPixelSeries = useCallback(
    async (
      wsPath: string,
      row: number,
      col: number,
      modelOverride?: InsarTsFitModel,
      stepDateOverride?: string,
      refOverride?: InsarTimeSeriesReferencePixel | null,
    ) => {
      const requestedModel = modelOverride ?? fitModel;
      const requestedStep =
        requestedModel === "linear_step"
          ? normalizeYyyyMmDd(stepDateOverride ?? drawerStepDate)
          : null;
      const effRef = refOverride === undefined ? drawerReferencePixel : refOverride;
      const compareRefKey =
        effRef && isFiniteNumber(effRef.lat) && isFiniteNumber(effRef.lon)
          ? `${effRef.lat.toFixed(6)},${effRef.lon.toFixed(6)}`
          : null;
      const token = pixelQueryTrackerRef.current.beginPixelQuery();
      setQueryingPixel(true);
      try {
        const px = await queryPreferredPoint(
          wsPath,
          { row, col },
          requestedModel,
          stepDateOverride,
          refOverride,
        );
        if (!pixelQueryTrackerRef.current.isPixelQueryCurrent(token)) return;
        if (px.status === "ok" && px.row != null && px.col != null) {
          setLastPickedCoords({
            row: px.row ?? row,
            col: px.col ?? col,
          });
        } else if (px.status === "ok") {
          setLastPickedCoords({ row, col });
        } else {
          setLastPickedCoords(null);
        }
        const appliedModel: InsarTsFitModel =
          px.fit_model === "linear_step"
            ? "linear_step"
            : px.fit_model === "linear_seasonal"
              ? "linear_seasonal"
              : requestedModel === "linear_step" && !requestedStep
                ? "linear"
                : requestedModel;
        setAppliedPixelSig({
          workspaceDir: wsPath.trim(),
          condaEnvPath: effectiveCondaPrefix ?? null,
          targetKey: `row:${px.row ?? row},col:${px.col ?? col}`,
          fitModel: appliedModel,
          stepDate: appliedModel === "linear_step" ? requestedStep : null,
          compareRefKey: px.compare_reference_applied === true ? compareRefKey : null,
        });
        setPixelData(px);
      } catch (err) {
        if (!pixelQueryTrackerRef.current.isPixelQueryCurrent(token)) return;
        setAppliedPixelSig(null);
        setPixelData(null);
        setPipelineErrorCode(extractInsarErrorCode(err));
        setPipelineError(extractHyp3ErrorMessage(err));
      } finally {
        if (pixelQueryTrackerRef.current.isPixelQueryCurrent(token)) {
          setQueryingPixel(false);
        }
      }
    },
    [drawerReferencePixel, drawerStepDate, fitModel, queryPreferredPoint]
  );

  const loadPixelByLatLon = useCallback(
    async (wsPath: string, lat: number, lon: number) => {
      const requestedStep =
        fitModel === "linear_step" ? normalizeYyyyMmDd(drawerStepDate) : null;
      const compareRefKey =
        drawerReferencePixel &&
        isFiniteNumber(drawerReferencePixel.lat) &&
        isFiniteNumber(drawerReferencePixel.lon)
          ? `${drawerReferencePixel.lat.toFixed(6)},${drawerReferencePixel.lon.toFixed(6)}`
          : null;
      const token = pixelQueryTrackerRef.current.beginPixelQuery();
      setQueryingPixel(true);
      try {
        const px = await queryPreferredPoint(wsPath, { lat, lon }, fitModel);
        if (!pixelQueryTrackerRef.current.isPixelQueryCurrent(token)) return;
        if (px.status === "ok" && px.row != null && px.col != null) {
          setLastPickedCoords({ row: px.row, col: px.col });
        } else {
          setLastPickedCoords(null);
        }
        const appliedModel: InsarTsFitModel =
          px.fit_model === "linear_step"
            ? "linear_step"
            : px.fit_model === "linear_seasonal"
              ? "linear_seasonal"
              : fitModel === "linear_step" && !requestedStep
                ? "linear"
                : fitModel;
        setAppliedPixelSig({
          workspaceDir: wsPath.trim(),
          condaEnvPath: effectiveCondaPrefix ?? null,
          targetKey:
            px.row != null && px.col != null
              ? `row:${px.row},col:${px.col}`
              : `lat:${lat.toFixed(6)},lon:${lon.toFixed(6)}`,
          fitModel: appliedModel,
          stepDate: appliedModel === "linear_step" ? requestedStep : null,
          compareRefKey: px.compare_reference_applied === true ? compareRefKey : null,
        });
        setPixelData(px);
      } catch (err) {
        if (!pixelQueryTrackerRef.current.isPixelQueryCurrent(token)) return;
        setAppliedPixelSig(null);
        setPixelData(null);
        setPipelineErrorCode(extractInsarErrorCode(err));
        setPipelineError(extractHyp3ErrorMessage(err));
      } finally {
        if (pixelQueryTrackerRef.current.isPixelQueryCurrent(token)) {
          setQueryingPixel(false);
        }
      }
    },
    [drawerReferencePixel, drawerStepDate, fitModel, queryPreferredPoint]
  );

  const handleRunMintpyPipeline = async (
    overrideParams?: Record<string, unknown>,
    overrideWorkspaceDir?: string | null,
    overrideManifestId?: string | null,
    projectContext?: InsarPipelineProjectContext | null,
  ) => {
    const runGen = hydrateGenRef.current;
    const invokedFromWorkbench =
      overrideManifestId !== undefined || overrideWorkspaceDir !== undefined;
    const explicitWs = overrideWorkspaceDir?.trim() || "";
    const explicitMid = overrideManifestId?.trim() || "";
    const fallbackLinkedWs =
      !invokedFromWorkbench && !activeStack
        ? (activePipelineWs || workspaceDir).trim()
        : "";
    if (invokedFromWorkbench) {
      if (!explicitWs && !explicitMid) {
        setPipelineError(t("panels.insarWorkbench.unboundStackHint"));
        return;
      }
    } else if (!activeStack?.mintpy_ready && !fallbackLinkedWs) {
      return;
    }

    let resolvedStack: IfgStackSummary | null = null;
    if (invokedFromWorkbench) {
      if (explicitMid) {
        let pool = manifestStacks;
        if (!hasLoadedManifestOnce) {
          pool = await refreshManifest();
          if (!mountedRef.current || hydrateGenRef.current !== runGen) return;
        }
        resolvedStack = pool.find((st) => st.stack_id === explicitMid) ?? null;
        if (!resolvedStack && !explicitWs) {
          setPipelineError(t("panels.insarWorkbench.unboundStackHint"));
          return;
        }
      }
    } else {
      resolvedStack = activeStack;
    }

    const effectiveExistingWs = explicitWs || fallbackLinkedWs;
    const canProceedWithExistingWs = Boolean(effectiveExistingWs);
    if (!resolvedStack?.mintpy_ready && !canProceedWithExistingWs) {
      setPipelineError(t("panels.insarWorkbench.unboundStackHint"));
      return;
    }

    if (invokedFromWorkbench) {
      workbenchBoundRef.current = true;
    }
    const pipelineOpId = ++pipelineRunOpRef.current;
    setRunningPipeline(true);
    setPipelineError(null);
    setPipelineErrorCode(null);
    setPipelinePrescription(null);
    setPipelineStatus(null);
    setPipelinePrepDone(false);
    setLastRunElapsedMs(null);
    setRunStageFailure(null);
    setRunCancelled(false);
    setWorkspaceError(null);
    setWorkspaceErrorCode(null);
    setOverviewData(null);
    setPixelData(null);
    setAppliedPixelSig(null);
    setQueryingPixel(false);
    setLastPickedCoords(null);
    setDrawerReferencePixel(null);
    setPinnedPixels([]);
    setTransectStart(null);
    setTransectEnd(null);
    setPickingTransectEndpoint(null);
    setDrawerStepDate("");
    pixelQueryTrackerRef.current.resetOverlay();
    setWeatherReport(null);
    era5StageOpRef.current += 1;
    stagedLoadGenRef.current += 1;
    gacosCrosscheckOpRef.current += 1;
    setStagingEra5(false);
    setEra5PlanState(null);
    setStagedEra5Files([]);
    setLoadingStagedEra5(false);
    setGacosRelDirState({ ok: true, relDir: "GACOS" });
    setEra5StageError(null);
    setCrosscheckingGacos(false);
    setGacosCrosscheckResult(null);
    setGacosCrosscheckError(null);
    setStagedEra5Notice(null);
    setLastExportInfo(null);
    runStartedAtRef.current = Date.now();

    const runOwner: { batchName: string | null; stackId: string; workspaceDir: string } = {
      batchName: invokedFromWorkbench ? null : selectedBatchName,
      stackId: resolvedStack?.stack_id ?? "",
      workspaceDir: effectiveExistingWs,
    };

    let targetInputDir = "";
    let targetWsDir = effectiveExistingWs;
    let phase: "prepare" | "mintpy" | "post" = "prepare";

    const effCohBased =
      typeof overrideParams?.network_coherence_based === "boolean"
        ? overrideParams.network_coherence_based
        : networkCoherenceBased;
    const effKeepMst =
      typeof overrideParams?.network_keep_min_span_tree === "boolean"
        ? overrideParams.network_keep_min_span_tree
        : networkKeepMst;
    const effWeightFunc =
      typeof overrideParams?.inversion_weight_func === "string" &&
      overrideParams.inversion_weight_func.trim()
        ? overrideParams.inversion_weight_func.trim()
        : inversionWeightFunc;
    const effCohRaw =
      typeof overrideParams?.network_min_coherence === "number"
        ? overrideParams.network_min_coherence
        : Number.parseFloat(coherenceThresholdText.trim());
    const effCoh =
      Number.isFinite(effCohRaw) && effCohRaw > 0 && effCohRaw <= 1 ? effCohRaw : 0.45;
    const effRefLalo =
      typeof overrideParams?.reference_lalo === "string"
        ? overrideParams.reference_lalo.trim() || null
        : referenceLalo.trim() || null;
    const rawUnwrap =
      typeof overrideParams?.unwrap_error_method === "string" &&
      overrideParams.unwrap_error_method.trim()
        ? overrideParams.unwrap_error_method.trim()
        : unwrapErrorMethod;
    const effUnwrap =
      rawUnwrap.toLowerCase().replace(/-/g, "_") === "bridging_phase_closure"
        ? "bridging+phase_closure"
        : rawUnwrap;
    const effTropo =
      typeof overrideParams?.tropo_method === "string" && overrideParams.tropo_method.trim()
        ? overrideParams.tropo_method.trim()
        : tropoMethod;

    const targetSourceKind = resolvePipelineTargetSourceKind({
      invokedFromWorkbench,
      resolvedStackSourceKind: resolvedStack?.source_kind ?? null,
      projectL2Engine: projectContext?.l2Engine ?? null,
      activeStackSourceKind: activeStack?.source_kind ?? null,
    });
    const nisarOpts = resolveNisarPipelineOptions(
      targetSourceKind,
      {
        applyIonosphere: nisarApplyIono,
        frequency: nisarFrequency,
        polarization: nisarPolarization,
      },
      overrideParams,
    );

    const paramsSnapshot: Record<string, unknown> = {
      network_coherence_based: effCohBased,
      network_min_coherence: effCoh,
      network_keep_min_span_tree: effKeepMst,
      reference_lalo: effRefLalo ?? "",
      unwrap_error_method: effUnwrap,
      unwrap_conn_comp_min_area: unwrapConnCompMinArea ?? null,
      unwrap_error_ramp: unwrapErrorRamp !== "no" ? unwrapErrorRamp : "no",
      unwrap_error_bridge_pts_radius: unwrapBridgePtsRadius ?? null,
      tropo_method: effTropo,
      inversion_weight_func: effWeightFunc,
      inversion_mask_dataset: inversionMaskDataset || null,
      inversion_mask_threshold: inversionMaskThreshold ?? null,
      solid_earth_tides: solidEarthTides,
      deramp: corrDeramp,
      topographic_residual: corrTopoRes,
      topographic_residual_step_func_date:
        normalizeStepFuncDateForMintpy(stepFuncDate) ?? (stepFuncDate.trim() || null),
      study_area_preset_id: selectedPresetId ?? null,
      ...nisarOpts,
    };

    const makeUniqueFallbackRunId = () =>
      `run_${Date.now()}_${Math.random().toString(36).slice(2, 8)}`;

    const emitSettled = (
      finalState: "completed" | "failed" | "cancelled",
      settledRunId: string | null,
      settledMintpyDir: string | null,
      settledOverview: MintpyOverviewData | null,
      settledQuality: InsarModeQualityVerdict | null,
      elapsedMs: number | null,
    ) => {
      if (activePipelineRunRef.current?.opId === pipelineOpId) {
        activePipelineRunRef.current = null;
      }
      if (!onPipelineSettled) return;
      const bounds = settledOverview?.map_overlay_bounds_latlon;
      const validBounds: [number, number, number, number] | null =
        Array.isArray(bounds) &&
        bounds.length === 4 &&
        bounds.every((n) => typeof n === "number" && Number.isFinite(n))
          ? [bounds[0], bounds[1], bounds[2], bounds[3]]
          : null;
      const resolvedEpochCount =
        (resolvedStack?.epoch_dates.length ?? 0) > 0
          ? resolvedStack!.epoch_dates.length
          : (settledOverview?.dates?.length ?? 0);
      const resolvedPairCount = resolvedStack
        ? Math.max(resolvedStack.products.length, resolvedStack.product_count)
        : 0;
      onPipelineSettled({
        runId: settledRunId?.trim() || makeUniqueFallbackRunId(),
        finalState,
        workspaceDir: targetWsDir || null,
        mintpyDir: settledMintpyDir,
        pairCount: resolvedPairCount > 0 ? resolvedPairCount : null,
        epochCount: resolvedEpochCount > 0 ? resolvedEpochCount : null,
        minMmYr: settledOverview?.stats?.min_mm_yr ?? null,
        maxMmYr: settledOverview?.stats?.max_mm_yr ?? null,
        meanMmYr: settledOverview?.stats?.mean_mm_yr ?? null,
        p98AbsMmYr: settledOverview?.stats?.p98_abs_mm_yr ?? null,
        validSampledPixels: settledOverview?.stats?.valid_sampled_pixels ?? null,
        durationMsTotal: elapsedMs,
        colormap: settledOverview?.colormap ?? null,
        modeQualityStatus: settledQuality?.status ?? null,
        modeQualityVerdictId: settledQuality?.verdict_id ?? null,
        previewPngPath: settledOverview?.preview_png_path ?? null,
        previewPngDataUrl: settledOverview?.preview_png_data_url ?? null,
        mapOverlayPngPath: settledOverview?.map_overlay_png_path ?? null,
        mapOverlayBoundsLatLon: validBounds,
        timeseriesBaseSha256: settledOverview?.provenance?.timeseries_base_sha256 ?? null,
        paramsSnapshot,
        projectContext: projectContext ?? null,
      });
    };

    const cleanupStream = () => {
      unsubPipelineRef.current?.();
      unsubPipelineRef.current = null;
      if (fallbackPollTimerRef.current) {
        clearInterval(fallbackPollTimerRef.current);
        fallbackPollTimerRef.current = null;
      }
    };

    let lastObservedRunId: string | null = null;
    let lastObservedMintpyDir: string | null = null;
    const normalizeWorkspacePath = (p: string | null | undefined): string =>
      (p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
    const runProjectId = projectContext?.projectId?.trim() || null;
    const isCurrentPipelineContext = () => {
      if (!mountedRef.current || hydrateGenRef.current !== runGen) return false;
      const normTarget = normalizeWorkspacePath(targetWsDir);
      if (normTarget && normalizeWorkspacePath(activeWorkspaceRef.current) !== normTarget) {
        return false;
      }
      if (!invokedFromWorkbench) {
        if (runOwner.stackId !== "" && activeStackIdRef.current !== runOwner.stackId) {
          return false;
        }
        if (activeBatchNameRef.current !== runOwner.batchName) {
          return false;
        }
      }
      return true;
    };

    try {
      if (canProceedWithExistingWs && (!resolvedStack || !resolvedStack.mintpy_ready)) {
        targetInputDir = targetWsDir;
        activePipelineRunRef.current = {
          opId: pipelineOpId,
          workspaceDir: normalizeWorkspacePath(targetWsDir),
          projectId: runProjectId,
        };
        activeWorkspaceRef.current = targetWsDir.trim();
      } else {
        const needsPrep =
          !workspaceResult ||
          workspaceResult.stack_id !== resolvedStack!.stack_id ||
          (targetWsDir && workspaceResult.workspace_dir !== targetWsDir) ||
          (workspaceDir.trim() && workspaceResult.workspace_dir !== workspaceDir.trim());
        const prep = needsPrep
          ? await prepareActiveStackWorkspace(
              resolvedStack,
              overrideParams,
              invokedFromWorkbench ? overrideWorkspaceDir ?? null : undefined,
            )
          : workspaceResult;
        if (!mountedRef.current || hydrateGenRef.current !== runGen) return;
        if (needsPrep) {
          setWorkspaceResult(prep);
        }
        targetInputDir = prep.effective_input_dir || prep.workspace_dir;
        targetWsDir = prep.workspace_dir;
        runOwner.workspaceDir = targetWsDir;
        // Record self-binding run BEFORE notifying parent so the resulting
        // project-inspection refresh -> hydrateWorkspace(targetWsDir, projectId)
        // recognizes this in-flight run instead of treating it as a workspace switch.
        activePipelineRunRef.current = {
          opId: pipelineOpId,
          workspaceDir: normalizeWorkspacePath(targetWsDir),
          projectId: runProjectId,
        };
        activeWorkspaceRef.current = targetWsDir.trim();
        onStackOrWorkspaceBound?.({
          stackId: resolvedStack?.stack_id ?? null,
          workspaceDir: targetWsDir,
        });
      }
      if (!mountedRef.current || hydrateGenRef.current !== runGen) return;
      setPipelinePrepDone(true);
      phase = "mintpy";

      activeWorkspaceRef.current = targetWsDir.trim();
      setActivePipelineWs(targetWsDir);

      cleanupStream();
      receivedLiveEventRef.current = false;
      const normWs = targetWsDir.trim().replace(/\\/g, "/").replace(/\/+$/, "");
      unsubPipelineRef.current = subscribeInsarPipelineEvents((evt) => {
        if (!isCurrentPipelineContext()) return;
        const evtWs = evt.workspace_dir.trim().replace(/\\/g, "/").replace(/\/+$/, "");
        if (evtWs !== normWs) return;
        receivedLiveEventRef.current = true;
        if (fallbackPollTimerRef.current) {
          clearInterval(fallbackPollTimerRef.current);
          fallbackPollTimerRef.current = null;
        }
        setPipelineStatus((prev) => applyInsarPipelineEvent(prev, evt, targetWsDir));
      });

      // Fallback recovery poll only if no structured host event has arrived yet
      fallbackPollTimerRef.current = setInterval(() => {
        if (!isCurrentPipelineContext() || receivedLiveEventRef.current) return;
        void insarMintpyGetRunStatus(targetWsDir)
          .then((snap) => {
            if (isCurrentPipelineContext() && !receivedLiveEventRef.current) {
              setPipelineStatus(snap);
            }
          })
          .catch(() => {
            // Early ticks before workspace mkdir are expected to miss run_status.json
          });
      }, 4000);

      const runStatus = await insarMintpyRunPipeline({
        input_dir: targetInputDir,
        workspace_dir: targetWsDir,
        params: {
          conda_env_path: effectiveCondaPrefix,
          network_coherence_based: effCohBased,
          network_min_coherence: effCoh,
          network_keep_min_span_tree: effKeepMst,
          reference_lalo: effRefLalo,
          unwrap_error_method: effUnwrap,
          unwrap_conn_comp_min_area: unwrapConnCompMinArea,
          unwrap_error_ramp: unwrapErrorRamp !== "no" ? unwrapErrorRamp : undefined,
          unwrap_error_bridge_pts_radius: unwrapBridgePtsRadius,
          troposphere: effTropo,
          tropo_method: effTropo,
          inversion_weight_func: effWeightFunc,
          inversion_mask_dataset: inversionMaskDataset || undefined,
          inversion_mask_threshold: inversionMaskThreshold,
          solid_earth_tides: solidEarthTides,
          deramp: corrDeramp,
          topographic_residual: corrTopoRes,
          topographic_residual_step_func_date:
            normalizeStepFuncDateForMintpy(stepFuncDate) ?? (stepFuncDate.trim() || undefined),
          study_area_preset_id: selectedPresetId ?? undefined,
          auto_clip_align: true,
          ...nisarOpts,
        },
      });
      if (!isCurrentPipelineContext()) return;
      lastObservedRunId = runStatus.run_id || null;
      lastObservedMintpyDir = runStatus.mintpy_dir || null;
      setPipelineStatus(runStatus);
      if (runStatus.state === "cancelled") {
        setRunCancelled(true);
        emitSettled(
          "cancelled",
          lastObservedRunId,
          lastObservedMintpyDir,
          null,
          runStatus.mode_quality ?? null,
          runStartedAtRef.current !== null ? Date.now() - runStartedAtRef.current : null,
        );
        return;
      }
      if (runStatus.state === "failed") {
        if (runStatus.error) {
          setPipelinePrescription(runStatus.error);
        }
        emitSettled(
          "failed",
          lastObservedRunId,
          lastObservedMintpyDir,
          null,
          runStatus.mode_quality ?? null,
          runStartedAtRef.current !== null ? Date.now() - runStartedAtRef.current : null,
        );
        return;
      }
      phase = "post";

      // Pipeline finalizes the selected tropospheric correction into timeseries_base.h5; chain reversible corrections before querying results.
      const tempCohNum = Number.parseFloat(tempCohText.trim());
      const corrRes = (await insarMintpyApplyCorrections({
        workspace_dir: targetWsDir,
        conda_env_path: effectiveCondaPrefix,
        reference_lalo: corrRefLalo.trim() || effRefLalo || "auto",
        reference_date: corrRefDate.trim() || "auto",
        deramp: corrDeramp,
        troposphere: effTropo,
        topographic_residual: corrTopoRes,
        step_func_date:
          normalizeStepFuncDateForMintpy(stepFuncDate) ?? (stepFuncDate.trim() || null),
        study_area_preset_id: selectedPresetId,
        temporal_coherence_threshold:
          Number.isFinite(tempCohNum) && tempCohNum >= 0 && tempCohNum <= 1 ? tempCohNum : 0.6,
      })) as MintpyCorrectionsSummary;
      if (!isCurrentPipelineContext()) return;
      setCorrectionsReport(corrRes);
      setPipelineStatus((prev) =>
        prev ? { ...prev, mode_quality: corrRes.mode_quality ?? null } : prev,
      );

      const reqOpts = requestedVelocityDisplayRef.current;
      const ov = (await insarMintpyQueryResult({
        workspace_dir: targetWsDir,
        conda_env_path: effectiveCondaPrefix,
        colormap: reqOpts.colormap,
        min_spatial_coh: reqOpts.minSpatialCoh,
        vabs_override_mm_yr: reqOpts.vabsOverrideMmYr,
        stretch_mode: reqOpts.stretchMode,
        vmin_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vminOverrideMmYr : null,
        vmax_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vmaxOverrideMmYr : null,
      })) as MintpyOverviewData;
      if (!isCurrentPipelineContext()) return;
      runOwner.workspaceDir = targetWsDir;
      setOverviewData(ov, { ...runOwner });
      void loadStagedEra5ForWorkspace(targetWsDir);
      const finalQuality = ov.mode_quality ?? corrRes.mode_quality ?? runStatus.mode_quality ?? null;
      setPipelineStatus((prev) =>
        prev ? { ...prev, mode_quality: finalQuality } : prev,
      );

      const nRows = ov.shape?.[0] ?? 0;
      const nCols = ov.shape?.[1] ?? 0;
      if (nRows > 0 && nCols > 0) {
        const midR = Math.floor(nRows / 2);
        const midC = Math.floor(nCols / 2);
        await loadPixelSeries(targetWsDir, midR, midC, fitModel);
      }

      if (!isCurrentPipelineContext()) return;
      emitTopToast({
        tone: "success",
        text: t("panels.hyp3.inversionPipelineDoneToast"),
      });
      // Stay on Step 04 so the honest pipeline timeline, warnings and logs remain
      // visible. The user advances to Step 05 with the explicit quality-summary CTA.
      const totalElapsed =
        runStartedAtRef.current !== null ? Date.now() - runStartedAtRef.current : null;
      if (totalElapsed !== null) {
        setLastRunElapsedMs(totalElapsed);
      }
      emitSettled(
        "completed",
        lastObservedRunId,
        lastObservedMintpyDir,
        ov,
        finalQuality,
        totalElapsed,
      );
    } catch (err) {
      if (!isCurrentPipelineContext()) return;
      const errCode = extractInsarErrorCode(err);
      const errMessage = extractHyp3ErrorMessage(err);
      const cancelled = errCode === "INSAR_RUN_CANCELLED";
      setPipelineErrorCode(errCode);
      setPipelineError(errMessage);
      if (cancelled) {
        setRunCancelled(true);
      }
      if (phase === "prepare") {
        setWorkspaceErrorCode(errCode);
        setWorkspaceError(errMessage);
        setRunStageFailure({ stage: "workspace_prepare", cancelled });
      } else if (phase === "post") {
        setRunStageFailure({ stage: "post_process", cancelled });
      }
      // Post-processing failures must never be overwritten by the on-disk MintPy
      // snapshot, which legitimately reports stages 2-6 as completed.
      if (phase !== "post" && targetWsDir) {
        try {
          const finalSnap = await insarMintpyGetRunStatus(targetWsDir);
          if (!isCurrentPipelineContext()) return;
          lastObservedRunId = finalSnap.run_id || lastObservedRunId;
          lastObservedMintpyDir = finalSnap.mintpy_dir || lastObservedMintpyDir;
          setPipelineStatus(finalSnap);
          if (finalSnap.state === "cancelled") {
            setRunCancelled(true);
          }
          if (finalSnap.error) {
            setPipelinePrescription(finalSnap.error);
          }
        } catch {
          // Non-fatal
        }
      }
      emitSettled(
        cancelled ? "cancelled" : "failed",
        lastObservedRunId,
        lastObservedMintpyDir,
        null,
        null,
        runStartedAtRef.current !== null ? Date.now() - runStartedAtRef.current : null,
      );
    } finally {
      if (activePipelineRunRef.current?.opId === pipelineOpId) {
        activePipelineRunRef.current = null;
      }
      if (pipelineRunOpRef.current === pipelineOpId) {
        cleanupStream();
        if (mountedRef.current) {
          setRunningPipeline(false);
        }
      }
    }
  };

  const handleCancelMintpy = async (overrideWorkspaceDir?: string | null) => {
    const target = overrideWorkspaceDir?.trim() || activePipelineWs;
    if (!target) return;
    try {
      await insarMintpyCancelRun(target);
    } catch {
      // Non-fatal
    }
  };

  useEffect(() => {
    return () => {
      clearStep05DisplayDebounce();
    };
  }, [clearStep05DisplayDebounce, activePipelineWs]);

  const executeVelocityDisplayUpdate = useCallback(
    async (
      patch: {
        colormap?: InsarVelocityColormap;
        minSpatialCoh?: number;
        vabsOverrideMmYr?: number | null;
        stretchMode?: InsarStretchMode;
        vminOverrideMmYr?: number | null;
        vmaxOverrideMmYr?: number | null;
      },
      workspaceDirOverride?: string | null,
    ) => {
      const overrideTrimmed = workspaceDirOverride?.trim() ?? "";
      const activeTrimmed = activeWorkspaceRef.current.trim();
      if (overrideTrimmed && activeTrimmed && overrideTrimmed !== activeTrimmed) {
        return;
      }
      const baseReq = requestedVelocityDisplayRef.current;
      const nextColormap =
        patch.colormap !== undefined
          ? normalizeVelocityColormap(patch.colormap)
          : baseReq.colormap;
      const nextMinCoh =
        patch.minSpatialCoh !== undefined ? patch.minSpatialCoh : baseReq.minSpatialCoh;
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
      const nextReq = {
        colormap: nextColormap,
        minSpatialCoh: nextMinCoh,
        vabsOverrideMmYr: nextVabsOverride,
        stretchMode: nextStretchMode,
        vminOverrideMmYr: nextVminOverride,
        vmaxOverrideMmYr: nextVmaxOverride,
      };
      requestedVelocityDisplayRef.current = nextReq;
      setRequestedDisplayState(nextReq);
      const trimmed = workspaceDirOverride?.trim() || activePipelineWs.trim();
      if (!trimmed) {
        setVelocityColormap(nextColormap);
        setVelocityMinSpatialCoh(nextMinCoh);
        setVelocityVabsOverride(nextVabsOverride);
        setVelocityStretchMode(nextStretchMode);
        setVelocityVminOverride(nextVminOverride);
        setVelocityVmaxOverride(nextVmaxOverride);
        return;
      }
      // Keep rendered colorbar strictly locked to the returned PNG while
      // requestedDisplayState exposes the user's latest choice immediately for QGIS export.
      const hGen = hydrateGenRef.current;
      const gen = ++velocityDisplayGenRef.current;
      try {
        const ov = (await insarMintpyQueryResult({
          workspace_dir: trimmed,
          conda_env_path: effectiveCondaPrefix,
          colormap: nextColormap,
          min_spatial_coh: nextMinCoh,
          vabs_override_mm_yr: nextVabsOverride,
          stretch_mode: nextStretchMode,
          vmin_override_mm_yr: nextStretchMode === "asymmetric" ? nextVminOverride : null,
          vmax_override_mm_yr: nextStretchMode === "asymmetric" ? nextVmaxOverride : null,
        })) as MintpyOverviewData;
        if (
          !mountedRef.current ||
          velocityDisplayGenRef.current !== gen ||
          hydrateGenRef.current !== hGen ||
          activeWorkspaceRef.current !== trimmed
        ) {
          return;
        }
        setVelocityColormap(normalizeVelocityColormap(ov.colormap ?? nextColormap));
        setVelocityMinSpatialCoh(ov.stats?.applied_min_spatial_coh ?? nextMinCoh);
        setVelocityVabsOverride(
          ov.stats?.vabs_override_mm_yr !== undefined
            ? (ov.stats.vabs_override_mm_yr ?? null)
            : nextVabsOverride,
        );
        setVelocityStretchMode(
          ov.stats?.stretch_mode === "asymmetric"
            ? "asymmetric"
            : ov.stats?.stretch_mode === "symmetric"
              ? "symmetric"
              : ov.stats?.stretch_mode === "auto"
                ? "auto"
                : nextStretchMode,
        );
        setVelocityVminOverride(
          ov.stats?.display_vmin_mm_yr !== undefined
            ? (ov.stats.display_vmin_mm_yr ?? null)
            : nextVminOverride,
        );
        setVelocityVmaxOverride(
          ov.stats?.display_vmax_mm_yr !== undefined
            ? (ov.stats.display_vmax_mm_yr ?? null)
            : nextVmaxOverride,
        );
        const capturedOwner = overviewMetaRef.current
          ? {
              batchName: overviewMetaRef.current.batchName,
              stackId: overviewMetaRef.current.stackId,
              workspaceDir: trimmed,
            }
          : { batchName: null, stackId: "", workspaceDir: trimmed };
        setOverviewData(ov, capturedOwner);
      } catch {
        // Keep previous rendered preview & colorbar strictly in lockstep on error.
      }
    },
    [activePipelineWs, effectiveCondaPrefix],
  );

  const handleStep05VelocityDisplayChange = useCallback(
    (patch: {
      colormap?: InsarVelocityColormap;
      minSpatialCoh?: number;
      vabsOverrideMmYr?: number | null;
      stretchMode?: InsarStretchMode;
      vminOverrideMmYr?: number | null;
      vmaxOverrideMmYr?: number | null;
    }) => {
      const baseReq = {
        ...requestedVelocityDisplayRef.current,
        ...pendingStep05DisplayPatchRef.current,
      };
      const nextColormap =
        patch.colormap !== undefined
          ? normalizeVelocityColormap(patch.colormap)
          : baseReq.colormap;
      const nextMinCoh =
        patch.minSpatialCoh !== undefined ? patch.minSpatialCoh : baseReq.minSpatialCoh;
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
      const optimistic = {
        colormap: nextColormap,
        minSpatialCoh: nextMinCoh,
        vabsOverrideMmYr: nextVabsOverride,
        stretchMode: nextStretchMode,
        vminOverrideMmYr: nextVminOverride,
        vmaxOverrideMmYr: nextVmaxOverride,
      };
      setRequestedDisplayState(optimistic);
      pendingStep05DisplayPatchRef.current = {
        ...pendingStep05DisplayPatchRef.current,
        ...patch,
      };
      if (step05DisplayDebounceRef.current !== null) {
        clearTimeout(step05DisplayDebounceRef.current);
      }
      const targetWs = activePipelineWs.trim();
      step05DisplayDebounceRef.current = setTimeout(() => {
        step05DisplayDebounceRef.current = null;
        const merged = pendingStep05DisplayPatchRef.current;
        pendingStep05DisplayPatchRef.current = {};
        void executeVelocityDisplayUpdate(merged, targetWs);
      }, 250);
    },
    [activePipelineWs, executeVelocityDisplayUpdate],
  );

  useEffect(() => {
    if (!workbenchControllerRef) return;
    workbenchControllerRef.current = {
      runPipeline: handleRunMintpyPipeline,
      cancelPipeline: handleCancelMintpy,
      hydrateWorkspace: async (wsDir: string | null, projectId?: string | null) => {
        const trimmed = wsDir?.trim() ?? "";
        const normIncoming = trimmed.replace(/\\/g, "/").replace(/\/+$/, "");
        const incomingProjectId = projectId?.trim() || null;
        const activeRun = activePipelineRunRef.current;
        const isSelfBindingActiveRun =
          activeRun !== null &&
          normIncoming.length > 0 &&
          activeRun.workspaceDir === normIncoming &&
          (!incomingProjectId || !activeRun.projectId || activeRun.projectId === incomingProjectId);
        if (isSelfBindingActiveRun) {
          // First-run workspace self-binding (onStackOrWorkspaceBound -> project refresh ->
          // applyInspection -> hydrateWorkspace): keep the in-flight run, its running state,
          // and its live event subscription intact.
          activeWorkspaceRef.current = trimmed;
          setActivePipelineWs(trimmed);
          setWorkspaceDir(trimmed);
          return;
        }
        activePipelineRunRef.current = null;
        workbenchBoundRef.current = trimmed.length > 0;
        const gen = ++hydrateGenRef.current;
        const dGen = ++velocityDisplayGenRef.current;
        applyingCorrectionsOpRef.current += 1;
        pipelineRunOpRef.current += 1;
        prepareOpRef.current += 1;
        weatherOpRef.current += 1;
        era5StageOpRef.current += 1;
        setPreparingWorkspace(false);
        stagedLoadGenRef.current += 1;
        gacosCrosscheckOpRef.current += 1;
        exportOpRef.current += 1;
        unsubPipelineRef.current?.();
        unsubPipelineRef.current = null;
        if (fallbackPollTimerRef.current) {
          clearInterval(fallbackPollTimerRef.current);
          fallbackPollTimerRef.current = null;
        }
        setApplyingCorrections(false);
        setRunningPipeline(false);
        setCheckingWeather(false);
        setStagingEra5(false);
        setCrosscheckingGacos(false);
        setExportingFormat(null);
        activeWorkspaceRef.current = trimmed;
        const resetDisplay = {
          colormap: "roma" as InsarVelocityColormap,
          minSpatialCoh: 0.4,
          vabsOverrideMmYr: null,
          stretchMode: "auto" as InsarStretchMode,
          vminOverrideMmYr: null,
          vmaxOverrideMmYr: null,
        };
        clearStep05DisplayDebounce();
        requestedVelocityDisplayRef.current = resetDisplay;
        setRequestedDisplayState(resetDisplay);
        setVelocityColormap("roma");
        setVelocityMinSpatialCoh(0.4);
        setVelocityVabsOverride(null);
        setVelocityStretchMode("auto");
        setVelocityVminOverride(null);
        setVelocityVmaxOverride(null);

        // Always clear previous project results/logs immediately on switch.
        pixelQueryTrackerRef.current.resetOverlay();
        setOverviewData(null);
        setCorrectionsReport(null);
        setPixelData(null);
        setAppliedPixelSig(null);
        setQueryingPixel(false);
        setLastPickedCoords(null);
        setDrawerReferencePixel(null);
        setPinnedPixels([]);
        setTransectStart(null);
        setTransectEnd(null);
        setPickingTransectEndpoint(null);
        setDrawerStepDate("");
        setWeatherReport(null);
        setWorkspaceResult(null);
        setEra5PlanState(null);
        setStagedEra5Files([]);
        setLoadingStagedEra5(false);
        setGacosRelDirState({ ok: true, relDir: "GACOS" });
        setEra5StageError(null);
        setGacosCrosscheckResult(null);
        setGacosCrosscheckError(null);
        setStagedEra5Notice(null);
        setLastExportInfo(null);
        setPipelineStatus(null);
        setPipelineError(null);
        setPipelineErrorCode(null);
        setPipelinePrescription(null);
        setRunStageFailure(null);
        setRunCancelled(false);
        if (!trimmed) {
          lastSyncedNisarParamsRef.current = null;
          setNisarApplyIono(true);
          setNisarFrequency("A");
          setNisarPolarization("AUTO");
        } else if (lastSyncedNisarParamsRef.current) {
          setNisarApplyIono(lastSyncedNisarParamsRef.current.applyIono);
          setNisarFrequency(lastSyncedNisarParamsRef.current.frequency);
          setNisarPolarization(lastSyncedNisarParamsRef.current.polarization);
        }

        if (!trimmed) {
          setActivePipelineWs("");
          setWorkspaceDir("");
          return;
        }
        setActivePipelineWs(trimmed);
        setWorkspaceDir(trimmed);
        // Auto-discover verified staged ERA5 files and Rust-resolved MintPy gacosDir.
        void loadStagedEra5ForWorkspace(trimmed, gen);
        try {
          const snap = await insarMintpyGetRunStatus(trimmed);
          if (
            !mountedRef.current ||
            gen !== hydrateGenRef.current ||
            activeWorkspaceRef.current !== trimmed
          ) {
            return;
          }
          setPipelineStatus(snap);
          if (snap.state === "completed") {
            try {
              const reqOpts = requestedVelocityDisplayRef.current;
              const ov = (await insarMintpyQueryResult({
                workspace_dir: trimmed,
                conda_env_path: effectiveCondaPrefix,
                colormap: reqOpts.colormap,
                min_spatial_coh: reqOpts.minSpatialCoh,
                vabs_override_mm_yr: reqOpts.vabsOverrideMmYr,
                stretch_mode: reqOpts.stretchMode,
                vmin_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vminOverrideMmYr : null,
                vmax_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vmaxOverrideMmYr : null,
              })) as MintpyOverviewData;
              if (
                mountedRef.current &&
                gen === hydrateGenRef.current &&
                velocityDisplayGenRef.current === dGen &&
                activeWorkspaceRef.current === trimmed
              ) {
                const resolvedMode: InsarStretchMode =
                  ov.stats?.stretch_mode === "asymmetric"
                    ? "asymmetric"
                    : ov.stats?.stretch_mode === "symmetric"
                      ? "symmetric"
                      : ov.stats?.stretch_mode === "auto"
                        ? "auto"
                        : reqOpts.stretchMode;
                requestedVelocityDisplayRef.current = {
                  colormap: normalizeVelocityColormap(ov.colormap ?? reqOpts.colormap),
                  minSpatialCoh: ov.stats?.applied_min_spatial_coh ?? reqOpts.minSpatialCoh,
                  vabsOverrideMmYr:
                    ov.stats?.vabs_override_mm_yr !== undefined
                      ? (ov.stats.vabs_override_mm_yr ?? null)
                      : reqOpts.vabsOverrideMmYr,
                  stretchMode: resolvedMode,
                  vminOverrideMmYr:
                    ov.stats?.display_vmin_mm_yr !== undefined
                      ? (ov.stats.display_vmin_mm_yr ?? null)
                      : reqOpts.vminOverrideMmYr,
                  vmaxOverrideMmYr:
                    ov.stats?.display_vmax_mm_yr !== undefined
                      ? (ov.stats.display_vmax_mm_yr ?? null)
                      : reqOpts.vmaxOverrideMmYr,
                };
                setVelocityColormap(requestedVelocityDisplayRef.current.colormap);
                setVelocityMinSpatialCoh(requestedVelocityDisplayRef.current.minSpatialCoh);
                setVelocityVabsOverride(requestedVelocityDisplayRef.current.vabsOverrideMmYr);
                setVelocityStretchMode(requestedVelocityDisplayRef.current.stretchMode);
                setVelocityVminOverride(requestedVelocityDisplayRef.current.vminOverrideMmYr);
                setVelocityVmaxOverride(requestedVelocityDisplayRef.current.vmaxOverrideMmYr);
                const matchedStack = manifestStacksRef.current.find(
                  (st) => normalizeWsPath(st.workspace_dir) === normIncoming,
                );
                setOverviewData(ov, {
                  batchName: null,
                  stackId: matchedStack ? matchedStack.stack_id : "",
                  workspaceDir: trimmed,
                });
                setPipelineStatus((prev) =>
                  prev
                    ? { ...prev, mode_quality: ov.mode_quality ?? prev.mode_quality ?? null }
                    : prev,
                );
              }
            } catch {
              // Workspace completed metadata exists even if Python overview query is unavailable.
            }
          }
        } catch {
          if (
            !mountedRef.current ||
            gen !== hydrateGenRef.current ||
            activeWorkspaceRef.current !== trimmed
          ) {
            return;
          }
          // Linked workspace has no run_status.json yet; keep cleared null state.
          setPipelineStatus(null);
        }
      },
      pushOverviewToMap: (preferredTitle?: string | null) => {
        if (!onPushToMap || !overviewData) return;
        const mapStack = effectiveStack;
        const rawStackName = mapStack?.name?.trim() || null;
        const cleanTitle =
          preferredTitle?.trim() && (!rawStackName || rawStackName.toLowerCase() === "interferograms")
            ? preferredTitle.trim()
            : rawStackName || preferredTitle?.trim() || null;
        const overlay = buildInsarMapOverlayFromResult({
          overview: overviewData,
          workspaceDir: activePipelineWs,
          condaEnvPath: effectiveCondaPrefix,
          stackId: mapStack?.stack_id ?? null,
          stackName: cleanTitle,
          sourceKind: mapStack?.source_kind ?? "hyp3",
          pipelineStatus,
          deramp: corrDeramp,
          troposphere: pipelineStatus ? executedTropo : tropoMethod,
          correctionsTroposphere: correctionsReport?.troposphere,
          executedTroposphere: pipelineStatus ? executedTropo : undefined,
          topographicResidual: corrTopoRes,
        });
        if (overlay) {
          onPushToMap(overlay);
        }
      },
      hydrateAndPushOverviewToMap: async (
        targetWs: string | null,
        preferredTitle?: string | null,
        sourceKindOverride?: string | null,
      ) => {
        if (!onPushToMap) return;
        const trimmed = targetWs?.trim() || "";
        if (!trimmed) return;
        // [R4-1 / R5-1] Bump hydrateGenRef and guard every await + final push so
        // switching projects/workspaces or unmounting mid-flight cancels stale run A.
        workbenchBoundRef.current = true;
        const gen = ++hydrateGenRef.current;
        const dGen = ++velocityDisplayGenRef.current;
        activeWorkspaceRef.current = trimmed;
        let freshOverview: MintpyOverviewData | null = null;
        let freshStatus: InsarPipelineRunStatus | null = null;
        try {
          const snap = await insarMintpyGetRunStatus(trimmed);
          if (
            !mountedRef.current ||
            hydrateGenRef.current !== gen ||
            activeWorkspaceRef.current !== trimmed
          ) {
            return;
          }
          freshStatus = snap;
          setPipelineStatus(snap);
          if (snap.state === "completed") {
            const reqOpts = requestedVelocityDisplayRef.current;
            freshOverview = (await insarMintpyQueryResult({
              workspace_dir: trimmed,
              conda_env_path: effectiveCondaPrefix,
              colormap: reqOpts.colormap,
              min_spatial_coh: reqOpts.minSpatialCoh,
              vabs_override_mm_yr: reqOpts.vabsOverrideMmYr,
              stretch_mode: reqOpts.stretchMode,
              vmin_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vminOverrideMmYr : null,
              vmax_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vmaxOverrideMmYr : null,
            })) as MintpyOverviewData;
            if (
              !mountedRef.current ||
              hydrateGenRef.current !== gen ||
              velocityDisplayGenRef.current !== dGen ||
              activeWorkspaceRef.current !== trimmed
            ) {
              return;
            }
            const matchedStack = manifestStacksRef.current.find(
              (st) => normalizeWsPath(st.workspace_dir) === normalizeWsPath(trimmed),
            );
            setOverviewData(freshOverview, {
              batchName: null,
              stackId: matchedStack ? matchedStack.stack_id : "",
              workspaceDir: trimmed,
            });
            setPipelineStatus((prev) =>
              prev
                ? { ...prev, mode_quality: freshOverview?.mode_quality ?? prev.mode_quality ?? null }
                : prev,
            );
          }
        } catch {
          return;
        }
        if (
          !freshOverview ||
          !mountedRef.current ||
          hydrateGenRef.current !== gen ||
          velocityDisplayGenRef.current !== dGen ||
          activeWorkspaceRef.current !== trimmed
        ) {
          return;
        }
        const matchedForPush =
          manifestStacksRef.current.find(
            (st) => normalizeWsPath(st.workspace_dir) === normalizeWsPath(trimmed),
          ) ?? null;
        const rawStackName = matchedForPush?.name?.trim() || null;
        const cleanTitle =
          preferredTitle?.trim() && (!rawStackName || rawStackName.toLowerCase() === "interferograms")
            ? preferredTitle.trim()
            : rawStackName || preferredTitle?.trim() || null;
        const freshExecutedTropo = resolveExecutedTroposphere(
          freshOverview.provenance?.troposphere,
          freshStatus,
        );
        const overlay = buildInsarMapOverlayFromResult({
          overview: freshOverview,
          workspaceDir: trimmed,
          condaEnvPath: effectiveCondaPrefix,
          stackId: matchedForPush?.stack_id ?? null,
          stackName: cleanTitle,
          sourceKind: sourceKindOverride?.trim() || matchedForPush?.source_kind || "hyp3",
          pipelineStatus: freshStatus,
          deramp: corrDeramp,
          troposphere: freshStatus ? freshExecutedTropo : tropoMethod,
          executedTroposphere: freshStatus ? freshExecutedTropo : undefined,
          topographicResidual: corrTopoRes,
        });
        if (overlay && mountedRef.current && hydrateGenRef.current === gen) {
          onPushToMap(overlay);
        }
      },
      updateVelocityDisplay: executeVelocityDisplayUpdate,
      importLocalDir: async () => {
        await handleBrowseLocalManifestDir();
      },
      verifyStack: async (stackId: string) => {
        let pool = manifestStacks;
        if (!hasLoadedManifestOnce) {
          pool = await refreshManifest();
        }
        const target = pool.find((st) => st.stack_id === stackId);
        if (target) {
          await handleVerifyStack(target);
        }
      },
      prepareWorkspace: async (stackId: string) => {
        const token = capturePrepareToken(true, stackId);
        let handedOff = false;
        try {
          let pool = manifestStacks;
          if (!hasLoadedManifestOnce) {
            pool = await refreshManifest();
            if (!isPrepareTokenCurrent(token)) return;
          }
          const target = pool.find((st) => st.stack_id === stackId);
          if (!target || !isPrepareTokenCurrent(token, target.stack_id)) return;
          handedOff = true;
          await handlePrepareWorkspace(target, token);
        } finally {
          if (!handedOff && mountedRef.current && prepareOpRef.current === token.opId) {
            setPreparingWorkspace(false);
          }
        }
      },
      syncEffectiveParams: (eff: Record<string, unknown>) => {
        if (typeof eff.network_coherence_based === "boolean") {
          setNetworkCoherenceBased(eff.network_coherence_based);
        }
        if (typeof eff.network_keep_min_span_tree === "boolean") {
          setNetworkKeepMst(eff.network_keep_min_span_tree);
        }
        if (typeof eff.inversion_weight_func === "string" && eff.inversion_weight_func.trim()) {
          setInversionWeightFunc(eff.inversion_weight_func.trim());
        }
        if (typeof eff.network_min_coherence === "number" && Number.isFinite(eff.network_min_coherence)) {
          setCoherenceThresholdText(String(eff.network_min_coherence));
        }
        if (typeof eff.reference_lalo === "string") {
          setReferenceLalo(eff.reference_lalo);
        }
        if (typeof eff.unwrap_error_method === "string" && eff.unwrap_error_method.trim()) {
          const norm = eff.unwrap_error_method.trim();
          setUnwrapErrorMethod(
            (norm === "bridging+phase_closure" ? "bridging+phase_closure" : norm) as
              | Hyp3MintpyUnwrapErrorMethod
              | "bridging+phase_closure",
          );
        }
        if (typeof eff.tropo_method === "string" && eff.tropo_method.trim()) {
          setTropoMethod(eff.tropo_method.trim() as Hyp3MintpyTropoMethod);
        }
        const nextIono =
          typeof eff.nisar_apply_ionosphere_correction === "boolean"
            ? eff.nisar_apply_ionosphere_correction
            : true;
        const nextFreqRaw =
          typeof eff.nisar_frequency === "string" ? eff.nisar_frequency.trim().toUpperCase() : "";
        const nextFreq: "A" | "B" =
          nextFreqRaw === "B" || nextFreqRaw === "FREQUENCYB" ? "B" : "A";
        const nextPol =
          "nisar_polarization" in eff && typeof eff.nisar_polarization === "string"
            ? eff.nisar_polarization.trim().toUpperCase() || "AUTO"
            : "AUTO";
        lastSyncedNisarParamsRef.current = {
          applyIono: nextIono,
          frequency: nextFreq,
          polarization: nextPol,
        };
        setNisarApplyIono(nextIono);
        setNisarFrequency(nextFreq);
        setNisarPolarization(nextPol);
      },
    };
    return () => {
      if (workbenchControllerRef) workbenchControllerRef.current = null;
    };
  });

  const handleReapplyCorrections = async () => {
    const capturedWorkspace = activePipelineWs.trim();
    if (!capturedWorkspace) return;
    if (pipelineStatus && !executedTropo) {
      setPipelineError(t("panels.hyp3.inversionTropoUnknownReapplyBlocked"));
      setPipelineErrorCode("INSAR_TROPO_MODE_UNKNOWN");
      return;
    }
    const effectiveCorrTropo: Hyp3MintpyTropoMethod =
      pipelineStatus && executedTropo ? executedTropo : tropoMethod;
    const hGen = hydrateGenRef.current;
    const opId = ++applyingCorrectionsOpRef.current;
    setApplyingCorrections(true);
    setPipelineError(null);
    setPipelineErrorCode(null);
    try {
      const tempCohNum = Number.parseFloat(tempCohText.trim());
      const corrRes = (await insarMintpyApplyCorrections({
        workspace_dir: capturedWorkspace,
        conda_env_path: effectiveCondaPrefix,
        reference_lalo: corrRefLalo.trim() || "auto",
        reference_date: corrRefDate.trim() || "auto",
        deramp: corrDeramp,
        troposphere: effectiveCorrTropo,
        topographic_residual: corrTopoRes,
        step_func_date:
          normalizeStepFuncDateForMintpy(stepFuncDate) ?? (stepFuncDate.trim() || null),
        study_area_preset_id: selectedPresetId,
        temporal_coherence_threshold:
          Number.isFinite(tempCohNum) && tempCohNum >= 0 && tempCohNum <= 1 ? tempCohNum : 0.6,
      })) as MintpyCorrectionsSummary;
      if (
        !mountedRef.current ||
        activeWorkspaceRef.current !== capturedWorkspace ||
        hydrateGenRef.current !== hGen
      ) {
        return;
      }
      setCorrectionsReport(corrRes);
      setDrawerReferencePixel(null);
      setPipelineStatus((prev) =>
        prev ? { ...prev, mode_quality: corrRes.mode_quality ?? null } : prev,
      );

      // Codex R3-1: claim a fresh display generation AFTER applyCorrections resolves
      // and query with the latest requested display options so concurrent colormap/filter
      // clicks never leave pre-correction velocities rendered.
      const reqOpts = requestedVelocityDisplayRef.current;
      const postDisplayGen = ++velocityDisplayGenRef.current;
      const ov = (await insarMintpyQueryResult({
        workspace_dir: capturedWorkspace,
        conda_env_path: effectiveCondaPrefix,
        colormap: reqOpts.colormap,
        min_spatial_coh: reqOpts.minSpatialCoh,
        vabs_override_mm_yr: reqOpts.vabsOverrideMmYr,
        stretch_mode: reqOpts.stretchMode,
        vmin_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vminOverrideMmYr : null,
        vmax_override_mm_yr: reqOpts.stretchMode === "asymmetric" ? reqOpts.vmaxOverrideMmYr : null,
      })) as MintpyOverviewData;
      if (
        !mountedRef.current ||
        activeWorkspaceRef.current !== capturedWorkspace ||
        hydrateGenRef.current !== hGen ||
        velocityDisplayGenRef.current !== postDisplayGen
      ) {
        return;
      }
      const capturedOwner = overviewMetaRef.current
        ? {
            batchName: overviewMetaRef.current.batchName,
            stackId: overviewMetaRef.current.stackId,
            workspaceDir: capturedWorkspace,
          }
        : { batchName: null, stackId: "", workspaceDir: capturedWorkspace };
      setOverviewData(ov, capturedOwner);
      setPipelineStatus((prev) =>
        prev ? { ...prev, mode_quality: ov.mode_quality ?? corrRes.mode_quality ?? null } : prev,
      );

      if (lastPickedCoords) {
        await loadPixelSeries(capturedWorkspace, lastPickedCoords.row, lastPickedCoords.col);
      }
    } catch (err) {
      if (
        mountedRef.current &&
        activeWorkspaceRef.current === capturedWorkspace &&
        hydrateGenRef.current === hGen
      ) {
        setPipelineErrorCode(extractInsarErrorCode(err));
        setPipelineError(extractHyp3ErrorMessage(err));
      }
    } finally {
      // Codex R3-2: clear only if this operation still owns applyingCorrections,
      // while hydrateWorkspace resets applyingCorrections immediately on A->B switch.
      if (mountedRef.current && applyingCorrectionsOpRef.current === opId) {
        setApplyingCorrections(false);
      }
    }
  };

  const handleCheckWeather = async () => {
    if (!overviewData?.dates || overviewData.dates.length === 0) return;
    const targetWsDir = activePipelineWs.trim();
    const runGen = hydrateGenRef.current;
    const opId = ++weatherOpRef.current;
    setCheckingWeather(true);
    setPipelineError(null);
    setPipelineErrorCode(null);
    try {
      let lat = pixelData?.status === "ok" ? pixelData.lat : undefined;
      let lon = pixelData?.status === "ok" ? pixelData.lon : undefined;
      if (lat == null || lon == null) {
        const b = overviewData.bounds_latlon;
        if (b && b.length >= 4) {
          lat = (b[0] + b[2]) / 2;
          lon = (b[1] + b[3]) / 2;
        }
      }
      if (lat == null || lon == null) {
        throw new Error(t("panels.hyp3.transitWeatherMissingCoords"));
      }
      const report = await insarCheckTransitWeather({
        latitude: lat,
        longitude: lon,
        dates: overviewData.dates,
        workspace_dir: targetWsDir || undefined,
      });
      if (
        !mountedRef.current ||
        hydrateGenRef.current !== runGen ||
        activeWorkspaceRef.current !== targetWsDir
      ) {
        return;
      }
      setWeatherReport(report);
    } catch (err) {
      if (
        mountedRef.current &&
        hydrateGenRef.current === runGen &&
        activeWorkspaceRef.current === targetWsDir
      ) {
        setPipelineErrorCode(extractInsarErrorCode(err));
        setPipelineError(extractHyp3ErrorMessage(err));
      }
    } finally {
      if (mountedRef.current && weatherOpRef.current === opId) {
        setCheckingWeather(false);
      }
    }
  };

  const resolveWeatherQueryInputs = ():
    | {
        ok: true;
        bbox: [number, number, number, number];
        epochsUtc: string[];
        hasExactHours: boolean;
        snapshotKey: string;
      }
    | { ok: false; reason: "projected_crs" | "missing_inputs" } => {
    let bbox: [number, number, number, number] | null = null;
    const ovBounds = overviewData?.bounds_latlon;
    if (ovBounds && ovBounds.length >= 4) {
      const candidate: [number, number, number, number] = [
        Number(ovBounds[1]),
        Number(ovBounds[0]),
        Number(ovBounds[3]),
        Number(ovBounds[2]),
      ];
      if (isValidWgs84Bbox(candidate)) {
        bbox = candidate;
      }
    }
    if (!bbox && effectiveStackOwnsCurrentWs && effectiveStack?.common_bounds && effectiveStack.common_bounds.length >= 4) {
      if (effectiveStack.crs_epsg === 4326) {
        const candidate: [number, number, number, number] = [
          Number(effectiveStack.common_bounds[0]),
          Number(effectiveStack.common_bounds[1]),
          Number(effectiveStack.common_bounds[2]),
          Number(effectiveStack.common_bounds[3]),
        ];
        if (isValidWgs84Bbox(candidate)) {
          bbox = candidate;
        }
      } else if (effectiveStack.crs_epsg != null) {
        const converted = utmBoundsToWgs84Bbox(effectiveStack.common_bounds, effectiveStack.crs_epsg);
        if (converted) {
          bbox = converted;
        } else {
          return { ok: false, reason: "projected_crs" };
        }
      }
    }
    if (!bbox) return { ok: false, reason: "missing_inputs" };

    // Extract real SAR acquisition UTC timestamps from granule filenames only when effectiveStack owns this workspace.
    const granuleUtcByDate = effectiveStackOwnsCurrentWs
      ? extractGranuleUtcTimestamps(effectiveStack?.products)
      : {};
    const rawDates =
      overviewData?.dates && overviewData.dates.length > 0
        ? overviewData.dates
        : effectiveStackOwnsCurrentWs
          ? effectiveStack?.epoch_dates ?? []
          : [];
    const epochsUtc: string[] = [];
    const seenDates = new Set<string>();
    let hasExactHours = true;
    for (const d of rawDates) {
      const trimmed = d.trim();
      const exactUtc = parseStrictUtcTimestamp(trimmed);
      if (exactUtc) {
        epochsUtc.push(exactUtc);
        const dk = extractCalendarYyyyMmDd(exactUtc);
        if (dk) seenDates.add(dk);
        continue;
      }
      const dateKey = extractCalendarYyyyMmDd(trimmed);
      if (!dateKey || seenDates.has(dateKey)) continue;
      seenDates.add(dateKey);
      if (granuleUtcByDate[dateKey]) {
        epochsUtc.push(granuleUtcByDate[dateKey]);
        continue;
      }
      hasExactHours = false;
      epochsUtc.push(`${dateKey.slice(0, 4)}-${dateKey.slice(4, 6)}-${dateKey.slice(6, 8)}T12:00:00Z`);
    }
    if (epochsUtc.length === 0) return { ok: false, reason: "missing_inputs" };
    const wsKey = activePipelineWs.trim() || workspaceResult?.workspace_dir?.trim() || "";
    const snapshotKey = `${effectiveStack?.stack_id ?? ""}|${wsKey}|${bbox.join(",")}|${epochsUtc.join(",")}`;
    return { ok: true, bbox, epochsUtc, hasExactHours, snapshotKey };
  };

  // Pure read-only planning action: never writes a multi-epoch summary into canonical
  // per-epoch ERA5_YYYYMMDD_HH.json files and atomically commits plan + estimate flag.
  const handleStageEra5ViaArco = async () => {
    const resolved = resolveWeatherQueryInputs();
    if (!resolved.ok) {
      setEra5PlanState(null);
      setEra5StageError(
        resolved.reason === "projected_crs"
          ? t("panels.hyp3.weatherEra5ProjectedCrsError")
          : t("panels.hyp3.weatherEra5MissingInputs"),
      );
      return;
    }
    const snapshotWsDir = activePipelineWs.trim() || workspaceResult?.workspace_dir?.trim() || "";
    const snapshotStackId = activeStack?.stack_id ?? "";
    const runGen = hydrateGenRef.current;
    const opId = ++era5StageOpRef.current;
    setStagingEra5(true);
    setEra5PlanState(null);
    setEra5StageError(null);
    try {
      const plan = await weatherPlanAtmosphericQuery({
        bbox: resolved.bbox,
        acquisition_epochs_utc: resolved.epochsUtc,
        variables: ["tcwv", "sp", "t2m", "z_sfc"],
        preferred_tier: "arco_era5",
      });
      if (
        !mountedRef.current ||
        hydrateGenRef.current !== runGen ||
        era5StageOpRef.current !== opId ||
        activeStackIdRef.current !== snapshotStackId ||
        (snapshotWsDir &&
          activeWorkspaceRef.current &&
          activeWorkspaceRef.current !== snapshotWsDir)
      ) {
        return;
      }
      setEra5PlanState({
        plan,
        isDateEstimate: !resolved.hasExactHours,
        snapshotKey: resolved.snapshotKey,
      });
    } catch (err) {
      if (
        mountedRef.current &&
        hydrateGenRef.current === runGen &&
        era5StageOpRef.current === opId
      ) {
        setEra5PlanState(null);
        setEra5StageError(formatWeatherError(err, t("panels.hyp3.weatherEra5StageError")));
      }
    } finally {
      if (mountedRef.current && era5StageOpRef.current === opId) {
        setStagingEra5(false);
      }
    }
  };

  const loadStagedEra5ForWorkspace = useCallback(
    async (wsDir: string, expectedHydrateGen?: number) => {
      const trimmed = wsDir.trim();
      if (!trimmed) {
        setStagedEra5Files([]);
        setGacosRelDirState({ ok: true, relDir: "GACOS" });
        return;
      }
      const runGen = expectedHydrateGen ?? hydrateGenRef.current;
      const loadId = ++stagedLoadGenRef.current;
      setLoadingStagedEra5(true);
      setStagedEra5Notice(null);
      try {
        const resp = await weatherListStagedEra5({ workspace_dir: trimmed });
        if (
          !mountedRef.current ||
          hydrateGenRef.current !== runGen ||
          stagedLoadGenRef.current !== loadId ||
          (activeWorkspaceRef.current && activeWorkspaceRef.current !== trimmed)
        ) {
          return;
        }
        if (resp.gacos_dir_outside_workspace || !resp.gacos_rel_dir) {
          setGacosRelDirState({ ok: false, reason: "outside_workspace" });
        } else {
          setGacosRelDirState({ ok: true, relDir: resp.gacos_rel_dir });
        }
        const parsed: ParsedStagedEra5File[] = resp.entries.map((e) => ({
          relPath: e.rel_path,
          epochUtc: e.epoch_utc,
          dateKey: extractCalendarYyyyMmDd(e.epoch_utc) ?? "",
          providerId: e.provider,
          ztdMm: e.ztd_mm,
          zwdMm: e.zwd_mm ?? null,
          zhdMm: null,
          losDelayEstMm: e.los_delay_est_mm ?? null,
          sha256: e.sha256,
        }));
        setStagedEra5Files(parsed);
        if (resp.warnings.length > 0) {
          setStagedEra5Notice(resp.warnings.slice(0, 2).join(" · "));
        }
      } catch (err) {
        if (
          mountedRef.current &&
          hydrateGenRef.current === runGen &&
          stagedLoadGenRef.current === loadId &&
          activeWorkspaceRef.current === trimmed
        ) {
          // Clear previously loaded entries so stale data is never shown after refresh failure.
          setStagedEra5Files([]);
          setGacosCrosscheckResult(null);
          setStagedEra5Notice(
            formatWeatherError(err, t("panels.hyp3.weatherGacosCrosscheckError")),
          );
        }
      } finally {
        if (mountedRef.current && stagedLoadGenRef.current === loadId) {
          setLoadingStagedEra5(false);
        }
      }
    },
    [t],
  );

  // Refreshes verified staged ERA5 entries via Rust `weather_list_staged_era5`.
  const handleLoadStagedEra5Files = async () => {
    const wsDir = activePipelineWs.trim();
    if (!wsDir) {
      setGacosCrosscheckError(t("panels.hyp3.weatherGacosCrosscheckMissingInputs"));
      return;
    }
    await loadStagedEra5ForWorkspace(wsDir);
  };

  const gacosSamplePoint = useMemo<{ lat: number | null; lon: number | null }>(() => {
    if (pixelData?.status === "ok" && isFiniteNumber(pixelData.lat) && isFiniteNumber(pixelData.lon)) {
      return { lat: pixelData.lat, lon: pixelData.lon };
    }
    if (isFiniteNumber(overviewData?.reference_lat) && isFiniteNumber(overviewData?.reference_lon)) {
      return { lat: overviewData.reference_lat, lon: overviewData.reference_lon };
    }
    if (overviewData?.bounds_latlon?.length === 4) {
      const b = overviewData.bounds_latlon;
      const south = Number(b[0]);
      const west = Number(b[1]);
      const north = Number(b[2]);
      const east = Number(b[3]);
      if (isValidWgs84Bbox([west, south, east, north])) {
        const lat = (south + north) / 2;
        const midLon = east >= west ? (west + east) / 2 : (west + (east + 360)) / 2;
        const lon = midLon > 180 ? midLon - 360 : midLon;
        return { lat, lon };
      }
    }
    return { lat: null, lon: null };
  }, [overviewData?.bounds_latlon, overviewData?.reference_lat, overviewData?.reference_lon, pixelData]);

  const gacosCrosscheckPlan = useMemo(() => {
    if (!gacosRelDirState.ok) {
      return { ok: false as const, reason: "outside_workspace" as const };
    }
    const granuleUtcByDate = effectiveStackOwnsCurrentWs
      ? extractGranuleUtcTimestamps(effectiveStack?.products)
      : {};
    const enrichedDates = (overviewData?.dates ?? []).map((raw) => {
      const exact = parseStrictUtcTimestamp(raw);
      if (exact) return exact;
      const dk = extractCalendarYyyyMmDd(raw);
      if (dk && granuleUtcByDate[dk]) return granuleUtcByDate[dk];
      return raw;
    });
    return buildGacosCrosscheckPayload({
      workspaceDir: activePipelineWs.trim(),
      gacosRelDir: gacosRelDirState.relDir,
      rawDates: enrichedDates,
      stagedFiles: stagedEra5Files,
      sampleLat: gacosSamplePoint.lat,
      sampleLon: gacosSamplePoint.lon,
    });
  }, [activePipelineWs, effectiveStack?.products, effectiveStackOwnsCurrentWs, gacosRelDirState, gacosSamplePoint, overviewData?.dates, stagedEra5Files]);

  const gacosCrosscheckDisabled = !gacosCrosscheckPlan.ok;
  const gacosCrosscheckDisabledHint = gacosCrosscheckPlan.ok
    ? null
    : gacosCrosscheckPlan.reason === "outside_workspace" ||
        gacosCrosscheckPlan.reason === "invalid_gacos_dir"
      ? t("panels.hyp3.weatherGacosOutsideWorkspaceError")
      : gacosCrosscheckPlan.reason === "no_sampling_point"
        ? t("panels.hyp3.weatherGacosMissingPointHint")
        : gacosCrosscheckPlan.reason === "date_only_epochs"
          ? t("panels.hyp3.weatherGacosDateOnlyHint")
          : gacosCrosscheckPlan.reason === "ambiguous_days"
            ? t("panels.hyp3.weatherGacosAmbiguousDaysHint")
            : t("panels.hyp3.weatherGacosCrosscheckNeedsStagedEra5");

  const crosscheckFingerprint = gacosCrosscheckPlan.ok
    ? [
        activePipelineWs.trim(),
        gacosRelDirState.ok ? gacosRelDirState.relDir : "outside",
        gacosSamplePoint.lat,
        gacosSamplePoint.lon,
        gacosCrosscheckPlan.totalCount,
        stagedEra5Files.map((f) => `${f.relPath}:${f.sha256 ?? ""}`).join(","),
        gacosCrosscheckPlan.request.gacos_samples.map((s) => s.epoch_utc).join(","),
      ].join("|")
    : "";
  useEffect(() => {
    gacosCrosscheckOpRef.current += 1;
    setCrosscheckingGacos(false);
    setGacosCrosscheckResult(null);
    setGacosCrosscheckError(null);
  }, [crosscheckFingerprint]);

  const handleCrosscheckGacosEra5 = async () => {
    if (!gacosCrosscheckPlan.ok) {
      setGacosCrosscheckError(gacosCrosscheckDisabledHint);
      return;
    }
    const snapshotWsDir = activePipelineWs.trim();
    const requestSnapshot = gacosCrosscheckPlan.request;

    const runGen = hydrateGenRef.current;
    const opId = ++gacosCrosscheckOpRef.current;
    setCrosscheckingGacos(true);
    setGacosCrosscheckError(null);
    setGacosCrosscheckResult(null);
    try {
      const res = await weatherCrosscheckGacosEra5(requestSnapshot);
      if (
        !mountedRef.current ||
        hydrateGenRef.current !== runGen ||
        activeWorkspaceRef.current !== snapshotWsDir ||
        gacosCrosscheckOpRef.current !== opId
      ) {
        return;
      }
      setGacosCrosscheckResult(res);
    } catch (err) {
      if (
        mountedRef.current &&
        hydrateGenRef.current === runGen &&
        activeWorkspaceRef.current === snapshotWsDir &&
        gacosCrosscheckOpRef.current === opId
      ) {
        setGacosCrosscheckError(
          formatWeatherError(err, t("panels.hyp3.weatherGacosCrosscheckError")),
        );
      }
    } finally {
      if (mountedRef.current && gacosCrosscheckOpRef.current === opId) {
        setCrosscheckingGacos(false);
      }
    }
  };

  const handleExportFormat = async (
    fmt: "geotiff" | "gpkg" | "shp" | "csv" | "qc_brief"
  ) => {
    const targetWsDir = activePipelineWs.trim();
    if (!targetWsDir) return;
    const runGen = hydrateGenRef.current;
    const opId = ++exportOpRef.current;
    setExportingFormat(fmt);
    setPipelineError(null);
    setPipelineErrorCode(null);
    const extMap = {
      geotiff: "velocity.tif",
      gpkg: "velocity.gpkg",
      shp: "velocity.shp",
      csv: "pixel_timeseries.csv",
      qc_brief: "processing_qc_brief.md",
    };
    const sep = targetWsDir.includes("\\") ? "\\" : "/";
    const outPath = `${targetWsDir.replace(/[\\/]+$/, "")}${sep}exports${sep}${extMap[fmt]}`;
    try {
      if (
        fmt === "csv" &&
        (fitModel === "linear_step" || effectiveStep05PixelData?.fit_model === "linear_step")
      ) {
        const cleanStep = normalizeYyyyMmDd(drawerStepDate);
        const currentRefKey =
          drawerReferencePixel &&
          isFiniteNumber(drawerReferencePixel.lat) &&
          isFiniteNumber(drawerReferencePixel.lon)
            ? `${drawerReferencePixel.lat.toFixed(6)},${drawerReferencePixel.lon.toFixed(6)}`
            : null;
        const sigMatchesCurrent =
          !queryingPixel &&
          appliedPixelSig !== null &&
          appliedPixelSig.workspaceDir === targetWsDir.trim() &&
          appliedPixelSig.condaEnvPath === (effectiveCondaPrefix ?? null) &&
          appliedPixelSig.fitModel === "linear_step" &&
          appliedPixelSig.stepDate === cleanStep &&
          appliedPixelSig.compareRefKey ===
            (effectiveStep05PixelData?.compare_reference_applied === true ? currentRefKey : null);
        const hasValidStepExport =
          sigMatchesCurrent &&
          effectiveStep05PixelData?.status === "ok" &&
          effectiveStep05PixelData.fit_model === "linear_step" &&
          cleanStep !== null &&
          Array.isArray(effectiveStep05PixelData.dates) &&
          Array.isArray(effectiveStep05PixelData.corrected_mm) &&
          Array.isArray(effectiveStep05PixelData.fitted_mm) &&
          effectiveStep05PixelData.fitted_mm.length === effectiveStep05PixelData.dates.length;
        if (!hasValidStepExport || !effectiveStep05PixelData?.dates || !effectiveStep05PixelData.corrected_mm) {
          setPipelineError(t("panels.hyp3.tsStepDatePrompt"));
          return;
        }
        const csv = formatPointSeriesCsv({
          row: effectiveStep05PixelData.row,
          col: effectiveStep05PixelData.col,
          lat: effectiveStep05PixelData.lat,
          lon: effectiveStep05PixelData.lon,
          fitModel: "linear_step",
          stepDate: cleanStep,
          losSign: effectiveStep05PixelData.los_sign,
          wavelengthM: effectiveStep05PixelData.wavelength_m,
          orbitDirection: effectiveStep05PixelData.orbit_direction,
          compareReferenceApplied: effectiveStep05PixelData.compare_reference_applied,
          dates: effectiveStep05PixelData.dates,
          rawMm: effectiveStep05PixelData.raw_mm,
          correctedMm: effectiveStep05PixelData.corrected_mm,
          fittedMm: effectiveStep05PixelData.fitted_mm,
          residualMm: effectiveStep05PixelData.residual_mm,
        });
        const filename = `eostage_point_linear_step_${cleanStep}.csv`;
        try {
          const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
          const url = URL.createObjectURL(blob);
          const a = document.createElement("a");
          a.href = url;
          a.download = filename;
          a.style.display = "none";
          document.body.appendChild(a);
          a.click();
          document.body.removeChild(a);
          URL.revokeObjectURL(url);
          emitTopToast({ tone: "success", text: t("panels.hyp3.tsPointStepCsvDone") });
        } catch (downloadErr) {
          setPipelineError(extractHyp3ErrorMessage(downloadErr));
        }
        return;
      }
      const csvRefParams =
        fmt === "csv" && drawerReferencePixel
          ? drawerReferencePixel.row != null && drawerReferencePixel.col != null
            ? {
                ref_row: drawerReferencePixel.row,
                ref_col: drawerReferencePixel.col,
              }
            : drawerReferencePixel.lat != null && drawerReferencePixel.lon != null
              ? {
                  compare_reference_lalo: `${drawerReferencePixel.lat},${drawerReferencePixel.lon}`,
                }
              : {}
          : {};
      const res = await insarMintpyExport({
        workspace_dir: targetWsDir,
        format: fmt,
        output_path: outPath,
        conda_env_path: effectiveCondaPrefix,
        max_points: 2000,
        row: effectiveStep05PixelData?.row ?? lastPickedCoords?.row,
        col: effectiveStep05PixelData?.col ?? lastPickedCoords?.col,
        fit_model: fitModel,
        ...(fitModel === "linear_step" && normalizeYyyyMmDd(drawerStepDate)
          ? { step_date: normalizeYyyyMmDd(drawerStepDate) as string }
          : {}),
        ...csvRefParams,
      });
      if (
        !mountedRef.current ||
        hydrateGenRef.current !== runGen ||
        activeWorkspaceRef.current !== targetWsDir
      ) {
        return;
      }
      const outStr = String(res.output_path || outPath);
      const sizeNum = Number(res.size_bytes || 0);
      setLastExportInfo({ format: fmt, output_path: outStr, size_bytes: sizeNum });
      emitTopToast({
        tone: "success",
        text: t("panels.hyp3.inversionExportSuccess", {
          format: fmt,
          path: outStr,
          size: formatBytes(sizeNum),
        }),
      });
    } catch (err) {
      if (
        mountedRef.current &&
        hydrateGenRef.current === runGen &&
        activeWorkspaceRef.current === targetWsDir
      ) {
        setPipelineErrorCode(extractInsarErrorCode(err));
        setPipelineError(extractHyp3ErrorMessage(err));
      }
    } finally {
      if (mountedRef.current && exportOpRef.current === opId) {
        setExportingFormat(null);
      }
    }
  };

  const handleOpenWorkspaceDir = async () => {
    const dir = (workspaceResult?.workspace_dir || activePipelineWs || workspaceDir).trim();
    if (!dir) return;
    setWorkspaceError(null);
    setWorkspaceErrorCode(null);
    try {
      if (usingBridgeFallback && !hasIfgManifestTestAdapterForTests()) {
        await hyp3OpenOutputDir(deployment, null, dir);
      } else {
        await ifgManifestOpenDir({
          stack_id: activeStack?.stack_id ?? null,
          workspace_dir: dir,
        });
      }
    } catch (err) {
      setWorkspaceErrorCode(extractInsarErrorCode(err));
      setWorkspaceError(extractHyp3ErrorMessage(err));
    }
  };

  const handleOpenGacosDir = async () => {
    const baseDir = (workspaceResult?.workspace_dir || activePipelineWs || workspaceDir).trim();
    if (!baseDir) return;
    const sep = baseDir.includes("\\") ? "\\" : "/";
    const gacosDir = `${baseDir.replace(/[\\/]+$/, "")}${sep}GACOS`;
    try {
      await hyp3OpenOutputDir(deployment, null, gacosDir);
    } catch {
      // Fall back to opening the workspace root when ./GACOS does not exist yet.
      emitTopToast({
        tone: "neutral",
        text: t("panels.hyp3.inversionGacosFallbackToast"),
      });
      await handleOpenWorkspaceDir();
    }
  };

  const handleCopyGacosPath = async () => {
    const baseDir = (workspaceResult?.workspace_dir || activePipelineWs || workspaceDir).trim();
    if (!baseDir) return;
    const sep = baseDir.includes("\\") ? "\\" : "/";
    const gacosDir = `${baseDir.replace(/[\\/]+$/, "")}${sep}GACOS`;
    try {
      await navigator.clipboard?.writeText(gacosDir);
      emitTopToast({ tone: "success", text: t("panels.hyp3.inversionGacosCopyPathDone") });
    } catch {
      // Clipboard blocked in non-secure context.
    }
  };

  const handleCopyMintpyInstallCmd = async () => {
    const cmd = "conda create -n mintpy -c conda-forge mintpy";
    try {
      await navigator.clipboard?.writeText(cmd);
      emitTopToast({ tone: "success", text: t("panels.hyp3.inversionMintpyCopyCmdDone") });
    } catch {
      // Clipboard blocked in non-secure context.
    }
  };

  const handleExportCfg = () => {
    if (!activeStack) return;
    const hyp3Unwrap: Hyp3MintpyUnwrapErrorMethod =
      unwrapErrorMethod === "bridging+phase_closure" ? "bridging_phase_closure" : unwrapErrorMethod;
    const bundle = generateMintpyPrepBundle(activeStack.name, {
      useGacos: tropoMethod === "gacos",
      tropoMethod,
      unwrapErrorMethod: hyp3Unwrap,
      outputDir: defaultOutputDir,
      hasConncomp: activeStack.has_conncomp_all,
      hasLvPhi: activeStack.has_lv_phi_any,
    });
    triggerTextFileDownload(
      "smallbaselineApp.cfg",
      bundle.cfgText,
      "text/plain;charset=utf-8"
    );
    emitTopToast({
      tone: "success",
      text: t("panels.hyp3.inversionExportCfgSuccess"),
    });
  };

  const handleExportPrepScript = () => {
    if (!activeStack) return;
    const hyp3Unwrap: Hyp3MintpyUnwrapErrorMethod =
      unwrapErrorMethod === "bridging+phase_closure" ? "bridging_phase_closure" : unwrapErrorMethod;
    const bundle = generateMintpyPrepBundle(activeStack.name, {
      useGacos: tropoMethod === "gacos",
      tropoMethod,
      unwrapErrorMethod: hyp3Unwrap,
      outputDir: defaultOutputDir,
      hasConncomp: activeStack.has_conncomp_all,
      hasLvPhi: activeStack.has_lv_phi_any,
    });
    triggerTextFileDownload(
      "prepare_hyp3_for_mintpy.py",
      bundle.prepScriptText,
      "text/x-python;charset=utf-8"
    );
    emitTopToast({
      tone: "success",
      text: t("panels.hyp3.inversionExportPrepSuccess"),
    });
  };

  const activePresetRedlines = useMemo(
    () =>
      evaluateInsarPresetRedlines({
        presetId: selectedPresetId,
        sourceKind: activeStack?.source_kind ?? null,
        deramp: corrDeramp,
        tropoMethod,
        topographicResidual: corrTopoRes,
        topographicResidualStepFuncDate: stepFuncDate,
        unwrapErrorMethod,
        nisarApplyIonosphere: nisarApplyIono,
        inversionMaskDataset: inversionMaskDataset || null,
      }),
    [
      selectedPresetId,
      activeStack?.source_kind,
      corrDeramp,
      tropoMethod,
      corrTopoRes,
      stepFuncDate,
      unwrapErrorMethod,
      nisarApplyIono,
      inversionMaskDataset,
    ],
  );
  const hasBlockingRedline = useMemo(
    () => activePresetRedlines.some((w) => w.severity === "error"),
    [activePresetRedlines],
  );
  const step05PresetRedlines = useMemo(
    () =>
      evaluateInsarPresetRedlines({
        presetId: selectedPresetId,
        sourceKind: activeStack?.source_kind ?? null,
        deramp: corrDeramp,
        tropoMethod: pipelineStatus ? (executedTropo ?? "") : tropoMethod,
        topographicResidual: corrTopoRes,
        topographicResidualStepFuncDate: stepFuncDate,
        unwrapErrorMethod,
        nisarApplyIonosphere: nisarApplyIono,
        inversionMaskDataset: inversionMaskDataset || null,
      }),
    [
      selectedPresetId,
      activeStack?.source_kind,
      corrDeramp,
      pipelineStatus,
      executedTropo,
      tropoMethod,
      corrTopoRes,
      stepFuncDate,
      unwrapErrorMethod,
      nisarApplyIono,
      inversionMaskDataset,
    ],
  );
  const step05HasBlockingRedline = useMemo(
    () =>
      Boolean(pipelineStatus && !executedTropo) ||
      step05PresetRedlines.some((w) => w.severity === "error"),
    [executedTropo, pipelineStatus, step05PresetRedlines],
  );
  const currentCompareRefKey = useMemo(
    () =>
      drawerReferencePixel &&
      isFiniteNumber(drawerReferencePixel.lat) &&
      isFiniteNumber(drawerReferencePixel.lon)
        ? `${drawerReferencePixel.lat.toFixed(6)},${drawerReferencePixel.lon.toFixed(6)}`
        : null,
    [drawerReferencePixel],
  );

  const effectiveStep05PixelData = useMemo<MintpyPixelData | null>(() => {
    if (!pixelData) return null;
    const compareRefSigMatches =
      !queryingPixel &&
      pixelData.compare_reference_applied === true &&
      appliedPixelSig !== null &&
      appliedPixelSig.workspaceDir === (activePipelineWs || workspaceDir).trim() &&
      appliedPixelSig.condaEnvPath === (effectiveCondaPrefix ?? null) &&
      appliedPixelSig.compareRefKey === currentCompareRefKey;
    if (
      compareRefSigMatches ||
      !drawerReferencePixel ||
      !pixelData.dates?.length ||
      !pixelData.corrected_mm?.length
    ) {
      return pixelData;
    }
    const reRef = computeReReferencedSeries(
      pixelData.dates,
      pixelData.corrected_mm,
      drawerReferencePixel,
    );
    if (reRef.dates.length === 0) return pixelData;
    const explicitEmptyFit =
      Array.isArray(pixelData.fitted_mm) && pixelData.fitted_mm.length === 0;
    const residuals = explicitEmptyFit
      ? []
      : reRef.valuesMm.map((v, i) => v - (reRef.trendMm[i] ?? v));
    const rms =
      !explicitEmptyFit && residuals.length >= 2
        ? Math.sqrt(residuals.reduce((acc, r) => acc + r * r, 0) / residuals.length)
        : null;
    return {
      ...pixelData,
      fit_model: "linear",
      step_offset_mm: null,
      seasonal_amplitude_mm: null,
      fit_rms_mm: rms !== null && Number.isFinite(rms) ? rms : null,
      dates: reRef.dates,
      corrected_mm: reRef.valuesMm,
      fitted_mm: explicitEmptyFit ? [] : reRef.trendMm,
      residual_mm: residuals,
      velocity_mm_yr: explicitEmptyFit ? null : reRef.velocityMmYr,
      fitted_velocity_mm_yr: explicitEmptyFit ? null : reRef.velocityMmYr,
      reference_lat: drawerReferencePixel.lat ?? pixelData.reference_lat,
      reference_lon: drawerReferencePixel.lon ?? pixelData.reference_lon,
    };
  }, [activePipelineWs, appliedPixelSig, currentCompareRefKey, drawerReferencePixel, effectiveCondaPrefix, pixelData, queryingPixel, workspaceDir]);

  const linkedWorkspacePath = (activePipelineWs || workspaceDir).trim();
  const hasLinkedMintpyWorkspace = Boolean(linkedWorkspacePath);
  const linkedWorkspaceName = useMemo(() => {
    if (!linkedWorkspacePath) return "";
    const parts = linkedWorkspacePath.replace(/[\\/]+$/, "").split(/[\\/]/).filter(Boolean);
    return parts[parts.length - 1] || linkedWorkspacePath;
  }, [linkedWorkspacePath]);

  const canRunMintpy =
    !runningPipeline &&
    !hasBlockingRedline &&
    (activeStack ? Boolean(activeStack.mintpy_ready) : hasLinkedMintpyWorkspace);

  const totalStageDurationMs = useMemo(
    () => (pipelineStatus?.stages ?? []).reduce((sum, s) => sum + (s.duration_ms || 0), 0),
    [pipelineStatus?.stages]
  );

  const modeQualityVerdict = useMemo(
    () =>
      selectCanonicalInsarModeQuality(
        overviewData?.mode_quality,
        correctionsReport?.mode_quality,
        pipelineStatus?.mode_quality,
      ),
    [overviewData?.mode_quality, correctionsReport?.mode_quality, pipelineStatus?.mode_quality],
  );

  const effectiveRunState = useMemo(
    () =>
      resolveInsarEffectiveRunState({
        runningPipeline,
        pipelineState: pipelineStatus?.state ?? null,
        runStageFailure,
        runCancelled,
      }),
    [pipelineStatus?.state, runCancelled, runStageFailure, runningPipeline],
  );

  const step04RunCompleted =
    effectiveRunState === "completed" && Boolean(overviewData && activePipelineWs);

  const troposphereModeLabel = useMemo(() => {
    if (tropoMethod === "no") return t("panels.hyp3.pipelineStepTroposphereSkipped");
    if (tropoMethod === "pyaps") return t("panels.hyp3.inversionTropoPyaps");
    if (tropoMethod === "opera") return t("panels.hyp3.inversionTropoOpera");
    if (tropoMethod === "gacos") return t("panels.hyp3.inversionTropoGacos");
    return t("panels.hyp3.inversionTropoHeightCorrelation");
  }, [tropoMethod, t]);

  const displayPipelineStages = useMemo(() => {
    const stageRecords = pipelineStatus?.stages ?? [];
    const anyStageStarted = stageRecords.length > 0 || Boolean(pipelineStatus?.current_step);
    const prepStepIsCurrent =
      normalizePipelineLogStage(pipelineStatus?.current_step) === "workspace_prepare";
    const prepCompleted = pipelinePrepDone || Boolean(workspaceResult) || anyStageStarted;
    const prepRunning =
      preparingWorkspace ||
      (runningPipeline &&
        ((!pipelinePrepDone && !anyStageStarted) ||
          (pipelineStatus?.state === "running" && prepStepIsCurrent)));
    const prepCancelled =
      pipelineStatus?.state === "cancelled" && prepStepIsCurrent;
    const prepFailed =
      runStageFailure?.stage === "workspace_prepare" ||
      (pipelineStatus?.state === "failed" && prepStepIsCurrent) ||
      (Boolean(workspaceError) && !prepCompleted);
    const postRunning = runningPipeline && pipelineStatus?.state === "completed";
    const postFailed =
      (runStageFailure?.stage === "post_process" && !runStageFailure.cancelled) ||
      (pipelineStatus?.state === "failed" &&
        pipelineStatus?.current_step === "post_process");
    const postCancelled =
      (runStageFailure?.stage === "post_process" &&
        Boolean(runStageFailure.cancelled)) ||
      (effectiveRunState === "cancelled" &&
        (pipelineStatus?.state === "completed" ||
          pipelineStatus?.current_step === "post_process"));
    const postCompleted = effectiveRunState === "completed";

    return INSAR_PIPELINE_DISPLAY_STAGES.map((meta) => {
      if (meta.key === "workspace_prepare") {
        const stepState = prepFailed
          ? "failed"
          : prepCancelled
            ? "cancelled"
            : prepRunning
              ? "running"
              : prepCompleted
                ? "completed"
                : "pending";
        return {
          key: meta.key,
          label: t(meta.labelKey),
          roleLabel: t(meta.roleKey),
          stepState: stepState as
            | "pending"
            | "running"
            | "completed"
            | "cached"
            | "failed"
            | "cancelled"
            | "skipped",
          durationMs: undefined as number | undefined,
        };
      }
      if (meta.key === "post_process") {
        // Stage 8 only turns failed when the post-MintPy corrections/query failed;
        // an earlier MintPy stage failure leaves it pending.
        const stepState = postFailed
          ? "failed"
          : postCancelled
            ? "cancelled"
            : postRunning
              ? "running"
              : postCompleted
                ? "completed"
                : "pending";
        return {
          key: meta.key,
          label: t(meta.labelKey),
          roleLabel: t(meta.roleKey),
          stepState: stepState as
            | "pending"
            | "running"
            | "completed"
            | "cached"
            | "failed"
            | "cancelled"
            | "skipped",
          durationMs: undefined as number | undefined,
        };
      }
      const matched = stageRecords.find((s) => s.step === meta.key);
      const isRunningStep = runningPipeline && pipelineStatus?.current_step === meta.key;
      const isFailedStep =
        effectiveRunState === "failed" &&
        pipelineStatus?.state === "failed" &&
        pipelineStatus?.current_step === meta.key;
      const isCancelledStep =
        effectiveRunState === "cancelled" &&
        (pipelineStatus?.current_step === meta.key ||
          matched?.status === "cancelled" ||
          matched?.status === "running");
      const label =
        meta.key === "correct_troposphere"
          ? `${t(meta.labelKey)} · ${troposphereModeLabel}`
          : t(meta.labelKey);
      const stepState = isCancelledStep
        ? "cancelled"
        : isRunningStep
          ? "running"
          : matched?.status === "completed"
            ? "completed"
            : matched?.status === "skipped_cached"
              ? "cached"
              : matched?.status === "skipped_disabled" || matched?.status === "skipped"
                ? "skipped"
                : meta.key === "correct_troposphere" &&
                    tropoMethod === "no" &&
                    effectiveRunState === "completed" &&
                    !matched
                  ? "skipped"
                  : matched?.status === "failed"
                    ? "failed"
                    : matched?.status === "cancelled"
                      ? "cancelled"
                      : isFailedStep
                        ? "failed"
                        : matched?.status === "running"
                          ? "running"
                          : "pending";
      return {
        key: meta.key,
        label,
        roleLabel: t(meta.roleKey),
        stepState: stepState as
          | "pending"
          | "running"
          | "completed"
          | "cached"
          | "failed"
          | "cancelled"
          | "skipped",
        durationMs: matched?.duration_ms,
      };
    });
  }, [
    effectiveRunState,
    pipelinePrepDone,
    pipelineStatus,
    preparingWorkspace,
    runStageFailure,
    runningPipeline,
    t,
    tropoMethod,
    troposphereModeLabel,
    workspaceError,
    workspaceResult,
  ]);

  const pipelineStateLabel =
    effectiveRunState === "completed"
      ? t("panels.hyp3.pipelineStatusCompleted")
      : effectiveRunState === "failed"
        ? t("panels.hyp3.pipelineStatusFailed")
        : effectiveRunState === "cancelled"
          ? t("panels.hyp3.pipelineStatusCancelled")
          : effectiveRunState === "running"
            ? t("panels.hyp3.pipelineStatusRunning")
            : null;

  const step04ElapsedMs = lastRunElapsedMs ?? totalStageDurationMs;

  const diagnosticCount =
    (manifestError ? 1 : 0) +
    (pipelineError ? 1 : 0) +
    (workspaceError ? 1 : 0) +
    (activeStack?.warnings.length ?? 0);

  return (
    <div
      data-testid="insar-inversion-tab"
      className="flex-1 min-h-0 flex flex-col overflow-hidden bg-sp-surface text-sp-text"
    >
      {/* Standalone fallback sub-step bar when mounted outside InsarProcessingPage */}
      {!controlledByParent && (
        <div
          data-testid="insar-standalone-stepbar"
          className="h-10 shrink-0 border-b border-sp-line bg-sp-canvas px-3 flex items-center justify-between gap-2"
        >
          <div className="flex items-center gap-1.5">
            {(
              [
                { key: "03", titleKey: "panels.hyp3.workflowStep03Title" },
                { key: "04", titleKey: "panels.hyp3.workflowStep04Title" },
                { key: "05", titleKey: "panels.hyp3.workflowStep05Title" },
              ] as const
            ).map((item) => (
              <button
                key={item.key}
                type="button"
                data-testid={`insar-standalone-step-${item.key}`}
                onClick={() => selectSubStep(item.key)}
                className={cn(
                  "h-7 px-2.5 rounded-sp-sm border text-[12px] font-medium cursor-pointer transition-colors",
                  currentStep === item.key
                    ? "border-sp-accent-fill bg-sp-selected text-sp-text font-semibold"
                    : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover"
                )}
              >
                {item.key} {t(item.titleKey)}
              </button>
            ))}
          </div>
          {onGoToJobs && (
            <button
              type="button"
              onClick={onGoToJobs}
              className="eo-settings-btn-secondary h-7 px-2.5 text-xs"
            >
              <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
              <span>{t("panels.hyp3.inversionManageJobsBtn")}</span>
            </button>
          )}
        </div>
      )}

      {/* MODULE 03: Stack Manifest & Workspace Prep (Calm 2-Column Workspace) */}
      {currentStep === "03" && (
        <div
          data-testid="insar-module-03-view"
          className="flex-1 min-h-0 flex overflow-hidden"
        >
          {/* Left Primary Column: Stack List + Local Import + Verify + Details */}
          <div className="flex-1 min-w-0 flex flex-col overflow-hidden bg-sp-surface">
            <div className="shrink-0 border-b border-sp-line bg-sp-canvas/60 px-4 py-2.5 flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 min-w-0">
                <span className="text-[13px] font-semibold text-sp-text truncate">
                  {t("panels.hyp3.manifestTitle")}
                </span>
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-mono font-semibold tabular-nums text-sp-text-secondary">
                  {manifestStacks.length}
                </span>
              </div>
              <div className="flex items-center gap-1.5 shrink-0">
                {onOpenLocalHyp3DinsarPair && (
                  <button
                    type="button"
                    data-testid="insar-step03-open-hyp3-pair-btn"
                    onClick={() => setDinsarQuickImportOpen((prev) => !prev)}
                    className="eo-settings-btn-primary h-7 px-2.5 text-[12px] whitespace-nowrap shrink-0"
                  >
                    <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.openLocalHyp3PairBtn")}</span>
                  </button>
                )}
                <button
                  type="button"
                  data-testid="insar-manifest-import-btn"
                  onClick={() => setImportPanelOpen((prev) => !prev)}
                  className="eo-settings-btn-secondary h-7 px-2.5 text-[12px] whitespace-nowrap shrink-0"
                >
                  <FolderPlus className="h-3.5 w-3.5" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.manifestImportBtn")}</span>
                </button>
              </div>
            </div>

            {dinsarQuickImportOpen && onOpenLocalHyp3DinsarPair && (
              <div
                data-testid="insar-step03-hyp3-pair-bar"
                className="shrink-0 border-b border-sp-line bg-sp-canvas px-4 py-2.5 space-y-2"
              >
                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    data-testid="insar-step03-hyp3-pair-input"
                    value={dinsarQuickPathText}
                    onChange={(e) => setDinsarQuickPathText(e.target.value)}
                    placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                    className="eo-settings-input h-8 flex-1 min-w-0 px-2.5 font-mono text-[12px]"
                  />
                  <button
                    type="button"
                    data-testid="insar-step03-hyp3-pair-browse-folder-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickDirectory(t("panels.hyp3.openLocalHyp3PairBtn"));
                      if (picked?.ok && picked.path) {
                        setDinsarQuickPathText(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-8 px-2.5 text-[12px] whitespace-nowrap shrink-0"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                  </button>
                  <button
                    type="button"
                    data-testid="insar-step03-hyp3-pair-browse-zip-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickOpenFile(
                        t("panels.hyp3.openLocalHyp3PairBtn"),
                        ["zip"],
                      );
                      if (picked?.ok && picked.path) {
                        setDinsarQuickPathText(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-8 px-2.5 text-[12px] whitespace-nowrap shrink-0"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseZip")}
                  </button>
                  <button
                    type="button"
                    data-testid="insar-step03-hyp3-pair-submit-btn"
                    disabled={openingLocalHyp3Pair || !dinsarQuickPathText.trim()}
                    onClick={() => void onOpenLocalHyp3DinsarPair(dinsarQuickPathText.trim())}
                    className="eo-settings-btn-primary h-8 px-3 text-[12px] whitespace-nowrap disabled:opacity-45"
                  >
                    {openingLocalHyp3Pair && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                    <span>{t("panels.hyp3.openLocalHyp3PairSubmit")}</span>
                  </button>
                </div>
              </div>
            )}

            {importPanelOpen && (
              <div
                data-testid="insar-manifest-import-bar"
                className="shrink-0 border-b border-sp-line bg-sp-canvas px-4 py-2.5 space-y-2"
              >
                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    data-testid="insar-manifest-import-path-input"
                    value={importDirText}
                    onChange={(e) => setImportDirText(e.target.value)}
                    placeholder={t("panels.hyp3.manifestImportPathPlaceholder")}
                    className="eo-settings-input h-8 flex-1 min-w-0 px-2.5 font-mono text-[12px]"
                  />
                  <button
                    type="button"
                    data-testid="insar-manifest-browse-btn"
                    disabled={importingLocal}
                    onClick={() => void handleBrowseLocalManifestDir()}
                    aria-label={t("panels.hyp3.changeDirBtn")}
                    className="eo-settings-btn-secondary h-8 w-8 !px-0 shrink-0"
                  >
                    <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                  </button>
                  <button
                    type="button"
                    data-testid="insar-manifest-import-submit-btn"
                    disabled={importingLocal || !importDirText.trim()}
                    onClick={() => void importFolderPath(importDirText)}
                    className="eo-settings-btn-primary h-8 px-3 text-[12px] whitespace-nowrap disabled:opacity-45"
                  >
                    {importingLocal
                      ? t("panels.hyp3.manifestImportingBtn")
                      : t("panels.hyp3.manifestImportSubmitBtn")}
                  </button>
                  <button
                    type="button"
                    data-testid="insar-manifest-import-cancel-btn"
                    onClick={() => setImportPanelOpen(false)}
                    className="eo-settings-btn-secondary h-8 px-2.5 text-[12px] whitespace-nowrap"
                  >
                    {t("panels.hyp3.manifestImportCancelBtn")}
                  </button>
                </div>
              </div>
            )}

            <div className="flex-1 min-h-0 overflow-y-auto p-4 space-y-3">
              {manifestError && (
                <div
                  role="alert"
                  data-testid="insar-manifest-error-alert"
                  className="flex items-start gap-2 rounded-sp-md border border-sp-line bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
                >
                  <AlertTriangle className="h-4 w-4 shrink-0" />
                  <span>{manifestError}</span>
                </div>
              )}

              {manifestStacks.length === 0 ? (
                <div data-testid="insar-inversion-empty-stacks" className="py-8">
                  <EmptyState
                    kind="first-use"
                    size="page"
                    visual={<EmptyStateIcon name="layers" size={48} />}
                    title={
                      loadingManifest
                        ? t("panels.hyp3.manifestImportingBtn")
                        : t("panels.hyp3.manifestEmptyTitle")
                    }
                    primaryAction={{
                      label: t("panels.hyp3.manifestImportBtn"),
                      onClick: () => setImportPanelOpen(true),
                    }}
                  />
                </div>
              ) : (
                <div
                  data-testid="insar-inversion-batch-list"
                  className="divide-y divide-sp-line rounded-sp-md border border-sp-line bg-sp-card overflow-hidden"
                >
                  {manifestStacks.map((stack) => {
                    const selected = activeStack?.stack_id === stack.stack_id;
                    const hasPathErr = stack.missing_path_count > 0;
                    const hasCorrupt = stack.corrupt_count > 0;
                    const hasLayerErr = stack.incomplete_layer_count > 0;
                    const hasGeomErr =
                      stack.geometry_status === "crs_mismatch" ||
                      stack.geometry_status === "no_overlap";
                    const isDisplacementProduct =
                      stack.product_family === "displacement_product";
                    const isExternalFormat =
                      isDisplacementProduct ||
                      stack.source_kind === "licsar" ||
                      stack.source_kind === "aria_gunw";
                    const statusBadgeClass =
                      hasCorrupt || hasPathErr || hasGeomErr
                        ? "bg-sp-danger-bg text-sp-danger-text"
                        : isExternalFormat
                          ? "border border-sp-line bg-sp-surface text-sp-text-secondary"
                          : hasLayerErr
                            ? "bg-sp-warning-bg text-sp-warning-text"
                            : "bg-sp-success-bg text-sp-success-text";
                    const statusBadgeLabel = hasCorrupt
                      ? t("panels.hyp3.manifestStatusCorrupt", {
                          count: String(stack.corrupt_count),
                        })
                      : hasPathErr
                        ? t("panels.hyp3.manifestStatusMissingPath", {
                            count: String(stack.missing_path_count),
                          })
                        : stack.geometry_status === "crs_mismatch"
                          ? t("panels.hyp3.manifestStatusCrsMismatch")
                          : stack.geometry_status === "no_overlap"
                            ? t("panels.hyp3.manifestStatusNoOverlap")
                            : isDisplacementProduct
                              ? t("panels.hyp3.manifestStatusDisplacementProduct")
                              : isExternalFormat
                                ? t("panels.hyp3.manifestStatusExternalFormat")
                                : hasLayerErr
                                  ? t("panels.hyp3.manifestStatusIncomplete", {
                                      count: String(stack.incomplete_layer_count),
                                    })
                                  : t("panels.hyp3.manifestStatusReady");

                    return (
                      <button
                        key={stack.stack_id}
                        type="button"
                        data-testid={`insar-inversion-batch-${stack.name}`}
                        data-stack-id={stack.stack_id}
                        onClick={() => onSelectBatchName(stack.stack_id)}
                        className={cn(
                          "w-full flex items-center justify-between gap-3 px-3.5 py-2.5 text-left text-[12px] transition-colors cursor-pointer border-l-2",
                          selected
                            ? "border-l-sp-accent-fill bg-sp-selected"
                            : "border-l-transparent hover:bg-sp-hover"
                        )}
                      >
                        <div className="min-w-0 flex-1 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="font-semibold text-sp-text truncate">
                              {stack.name}
                            </span>
                            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary">
                              {t(manifestSourceLabelKey(stack.source_kind))}
                            </span>
                            {stack.source_kind === "nisar_gunw" && (
                              <span
                                data-testid="insar-nisar-iono-badge"
                                className="rounded-sp-sm border border-sp-accent-fill/30 bg-sp-selected px-1.5 py-0.5 text-xs font-medium text-sp-text"
                              >
                                {t("panels.hyp3.manifestNisarIonoBadge")}
                              </span>
                            )}
                            <span
                              className={cn(
                                "rounded-sp-sm px-1.5 py-0.5 text-xs font-semibold",
                                statusBadgeClass
                              )}
                            >
                              {statusBadgeLabel}
                            </span>
                            {stack.has_conncomp_all && (
                              <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary">
                                conncomp
                              </span>
                            )}
                          </div>
                          <div className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
                            {t("panels.hyp3.manifestPairStats", {
                              ready: String(stack.ready_product_count),
                              total: String(stack.product_count),
                              size: formatBytes(stack.total_bytes),
                            })}
                            {stack.epoch_dates.length >= 2
                              ? ` · ${stack.epoch_dates[0]}–${stack.epoch_dates[stack.epoch_dates.length - 1]}`
                              : ""}
                            {stack.crs_epsg ? ` · EPSG:${stack.crs_epsg}` : ""}
                          </div>
                        </div>
                        {selected && (
                          <CheckCircle2
                            className="h-4 w-4 shrink-0 text-sp-success-text"
                            strokeWidth={1.75}
                          />
                        )}
                      </button>
                    );
                  })}
                </div>
              )}

              {/* Selected Stack Integrity Actions & Products Manifest */}
              {activeStack && !usingBridgeFallback && (
                <div
                  data-testid="insar-manifest-selected-bar"
                  className="rounded-sp-md border border-sp-line bg-sp-card p-3 space-y-2.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div
                      className="font-mono text-xs text-sp-text-muted truncate min-w-0 flex-1"
                      title={activeStack.root_dir ?? undefined}
                    >
                      {activeStack.root_dir ? activeStack.root_dir : activeStack.name}
                    </div>
                    <div className="flex items-center gap-1.5 shrink-0">
                      <button
                        type="button"
                        data-testid="insar-manifest-verify-btn"
                        disabled={verifyingStackId === activeStack.stack_id}
                        onClick={() => void handleVerifyStack(activeStack)}
                        className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
                      >
                        <ShieldCheck className="h-3.5 w-3.5" strokeWidth={1.75} />
                        <span>
                          {verifyingStackId === activeStack.stack_id
                            ? t("panels.hyp3.manifestVerifyingBtn")
                            : t("panels.hyp3.manifestVerifyBtn")}
                        </span>
                      </button>
                      <button
                        type="button"
                        data-testid="insar-manifest-remove-btn"
                        disabled={removingStackId === activeStack.stack_id}
                        title={t("panels.hyp3.manifestRemoveTitle")}
                        onClick={() => void handleRemoveStack(activeStack)}
                        className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap text-sp-danger-text"
                      >
                        <Trash2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                        <span>{t("panels.hyp3.manifestRemoveBtn")}</span>
                      </button>
                    </div>
                  </div>

                  {activeStack.warnings.length > 0 && (
                    <div
                      data-testid="insar-manifest-warning-banner"
                      className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2.5 py-1.5 space-y-0.5 text-xs text-sp-warning-text"
                    >
                      {activeStack.warnings.map((w, idx) => (
                        <div key={idx}>{w}</div>
                      ))}
                    </div>
                  )}

                  {activeStack.products.length > 0 && (
                    <details
                      data-testid="insar-manifest-products-details"
                      className="text-xs text-sp-text-secondary"
                    >
                      <summary className="cursor-pointer font-semibold text-sp-text-secondary select-none">
                        {t("panels.hyp3.manifestProductsSummary", {
                          count: String(activeStack.products.length),
                        })}
                      </summary>
                      <div className="mt-2 space-y-1 max-h-44 overflow-y-auto">
                        {activeStack.products.map((prod: IfgProductEntry) => {
                          const statusKey =
                            prod.disk_status === "ready"
                              ? "panels.hyp3.manifestEntryReady"
                              : prod.disk_status === "incomplete_layers"
                                ? "panels.hyp3.manifestEntryIncomplete"
                                : prod.disk_status === "corrupt" ||
                                    prod.disk_status === "checksum_mismatch"
                                  ? "panels.hyp3.manifestEntryCorrupt"
                                  : "panels.hyp3.manifestEntryMissing";
                          return (
                            <div
                              key={prod.product_id}
                              className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5 font-mono text-xs"
                            >
                              <span className="truncate min-w-0 flex-1 text-sp-text">
                                {prod.display_name}
                              </span>
                              {!prod.layers.conncomp && (
                                <span className="rounded-sp-sm bg-sp-warning-bg px-1.5 py-0.5 text-sp-warning-text shrink-0">
                                  {t("panels.hyp3.manifestLayerNoConncomp")}
                                </span>
                              )}
                              <span
                                className={cn(
                                  "rounded-sp-sm px-1.5 py-0.5 font-semibold shrink-0",
                                  prod.disk_status === "ready"
                                    ? "bg-sp-success-bg text-sp-success-text"
                                    : "bg-sp-warning-bg text-sp-warning-text"
                                )}
                              >
                                {t(statusKey)}
                              </span>
                            </div>
                          );
                        })}
                      </div>
                    </details>
                  )}
                </div>
              )}
            </div>
          </div>

          {/* Right Panel: Workspace Directory + Collapsed Secondary Script Tools + Next CTA */}
          {step03RightPaneOpen && (
          <aside
            data-testid="insar-step03-right-pane"
            className="w-[316px] xl:w-[344px] shrink-0 border-l border-sp-line bg-sp-canvas flex flex-col min-h-0"
          >
            <div className="flex-1 min-h-0 overflow-y-auto p-3.5 space-y-3.5">
              <div className="space-y-1">
                <div className="flex items-center gap-1.5">
                  <Layers className="h-3.5 w-3.5 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
                  <span className="text-[12.5px] font-semibold text-sp-text">
                    {t("panels.hyp3.workflowStep03Title")}
                  </span>
                </div>
                <div className="text-xs text-sp-text-muted truncate">
                  {activeStack
                    ? t("panels.hyp3.inversionSelectedBatchHint", { name: activeStack.name })
                    : t("panels.hyp3.inversionNoBatchSelectedHint")}
                </div>
              </div>

              <div className="space-y-1">
                <div className="flex items-center justify-between gap-2">
                  <label
                    htmlFor="insar-workspace-dir-input"
                    className="text-[12px] font-medium text-sp-text-secondary"
                  >
                    {t("panels.hyp3.inversionWorkspaceDirLabel")}
                  </label>
                  <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintWorkspaceDir")}</span>
                </div>
                <div className="flex items-center gap-1.5">
                  <input
                    id="insar-workspace-dir-input"
                    data-testid="insar-workspace-dir-input"
                    type="text"
                    value={workspaceDir}
                    onChange={(e) => setWorkspaceDir(e.target.value)}
                    placeholder={
                      defaultOutputDir ||
                      t("panels.hyp3.inversionWorkspaceDirPlaceholder")
                    }
                    className="eo-settings-input h-8 flex-1 min-w-0 px-2.5 font-mono text-[12px]"
                  />
                  <button
                    type="button"
                    onClick={() => void handleBrowseWorkspaceDir()}
                    aria-label={t("panels.hyp3.changeDirBtn")}
                    className="eo-settings-btn-secondary h-8 w-8 !px-0 shrink-0"
                  >
                    <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                  </button>
                </div>
              </div>

              {(!activeStack ||
                activeStack.source_kind === "local_dir" ||
                activeStack.source_kind === "local_isce") && (
                <details
                  data-testid="insar-local-safe-preflight"
                  open={localSafePreflightOpen}
                  onToggle={(e) =>
                    setLocalSafePreflightOpen((e.currentTarget as HTMLDetailsElement).open)
                  }
                  className="border-t border-sp-line pt-3 space-y-2"
                >
                  <summary className="cursor-pointer text-xs font-semibold text-sp-text-secondary select-none">
                    {t("panels.hyp3.localSafePreflightTitle")}
                  </summary>
                  {localSafePreflightOpen && (
                    <div className="pt-2">
                      <BurstSafePreflightCard
                        onOpenRuntimeSettings={onOpenRuntimeSettings}
                        onOpenInsarHyp3={onOpenInsarHyp3}
                      />
                    </div>
                  )}
                </details>
              )}

              {/* Collapsed-by-default Secondary Workspace & CLI Script Export */}
              <details
                data-testid="insar-secondary-scripts-details"
                open={Boolean(workspaceResult) || undefined}
                className="border-t border-sp-line pt-3 space-y-2"
              >
                <summary className="cursor-pointer text-xs font-semibold text-sp-text-muted uppercase tracking-wider select-none">
                  {t("panels.hyp3.secondaryScriptsTitle")}
                </summary>
                <div className="pt-2 space-y-2">
                  <button
                    type="button"
                    data-testid="insar-prepare-mintpy-workspace-btn"
                    disabled={
                      !activeStack || !activeStack.mintpy_ready || preparingWorkspace || runningPipeline
                    }
                    onClick={() => void handlePrepareWorkspace()}
                    className="eo-settings-btn-secondary h-8 w-full text-[12px] disabled:opacity-45"
                  >
                    <Layers className="h-3.5 w-3.5" strokeWidth={1.75} />
                    <span>
                      {preparingWorkspace
                        ? t("panels.hyp3.inversionPreparingWorkspaceBtn")
                        : t("panels.hyp3.inversionPrepareWorkspaceBtn")}
                    </span>
                  </button>
                  <div className="grid grid-cols-2 gap-1.5">
                    <button
                      type="button"
                      data-testid="insar-export-mintpy-cfg-btn"
                      disabled={!activeStack}
                      onClick={handleExportCfg}
                      className="eo-settings-btn-secondary h-7 w-full text-xs disabled:opacity-45"
                    >
                      <Download className="h-3.5 w-3.5" strokeWidth={1.75} />
                      <span>smallbaseline.cfg</span>
                    </button>
                    <button
                      type="button"
                      data-testid="insar-export-mintpy-prep-btn"
                      disabled={!activeStack}
                      onClick={handleExportPrepScript}
                      className="eo-settings-btn-secondary h-7 w-full text-xs disabled:opacity-45"
                    >
                      <FileCode2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                      <span>prepare (.py)</span>
                    </button>
                  </div>
                </div>
              </details>

              {workspaceError && (
                <div
                  role="alert"
                  className="rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
                >
                  {workspaceError}
                </div>
              )}

              {workspaceResult && (
                <div
                  data-testid="insar-workspace-result-card"
                  className="rounded-sp-sm border border-sp-line bg-sp-surface p-2.5 space-y-1.5 text-xs"
                >
                  <div className="font-semibold text-sp-success-text">
                    {t("panels.hyp3.inversionWorkspaceReadySummary", {
                      unpacked: String(workspaceResult.unpacked_pair_count),
                      total: String(workspaceResult.total_pair_count),
                      bperp: String(workspaceResult.valid_bperp_count),
                    })}
                  </div>
                  <div
                    className="font-mono text-sp-text-secondary break-all"
                    title={workspaceResult.workspace_dir}
                  >
                    {workspaceResult.workspace_dir}
                  </div>
                  {workspaceResult.generated_files.length > 0 && (
                    <div className="space-y-0.5 font-mono text-sp-text-muted max-h-24 overflow-y-auto">
                      {workspaceResult.generated_files.map((fname) => (
                        <div key={fname} className="truncate">
                          · {fname}
                        </div>
                      ))}
                    </div>
                  )}
                  {workspaceResult.warnings.length > 0 && (
                    <div className="text-sp-warning-text space-y-0.5">
                      {workspaceResult.warnings.map((w, idx) => (
                        <div key={idx}>{w}</div>
                      ))}
                    </div>
                  )}
                  <button
                    type="button"
                    data-testid="insar-open-workspace-dir-btn"
                    onClick={() => void handleOpenWorkspaceDir()}
                    className="eo-settings-btn-secondary h-7 w-full text-xs"
                  >
                    <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.inversionOpenWorkspaceDirBtn")}</span>
                  </button>
                </div>
              )}

              <div className="pt-2">
                <button
                  type="button"
                  data-testid="insar-step03-next-btn"
                  disabled={!activeStack}
                  onClick={() => selectSubStep("04")}
                  className="eo-settings-btn-primary h-8 w-full text-[12px] disabled:opacity-45"
                >
                  <span>{t("panels.hyp3.step03NextToPipelineBtn")}</span>
                  <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
                </button>
              </div>
            </div>
          </aside>
          )}
        </div>
      )}

      {/* MODULE 04: Inversion Setup & Vertical 7-Stage MintPy Execution Pipeline */}
      {currentStep === "04" && (
        <div
          data-testid="insar-module-04-view"
          className="flex-1 min-h-0 flex flex-col overflow-hidden bg-sp-surface @container"
        >
          <div
            data-testid="insar-step04-scroll-shell"
            className="flex-1 min-h-0 flex flex-col overflow-y-auto @5xl:overflow-hidden"
          >
          <div
            data-testid="insar-step04-layout-grid"
            className="mx-auto w-full max-w-[1560px] @5xl:flex-1 @5xl:min-h-0 px-4 py-4 @5xl:px-5 grid grid-cols-1 @5xl:grid-cols-12 gap-5 items-start @5xl:items-stretch"
          >
          {/* Left Parameter & Runtime Control Column */}
          {step04LeftPaneOpen && (
          <aside
            data-testid="insar-step04-left-pane"
            className="@5xl:col-span-6 flex flex-col min-h-0 @5xl:h-full rounded-sp-md border border-sp-line bg-sp-canvas overflow-hidden"
          >
            <div className="flex-1 min-h-0 overflow-y-auto p-4 space-y-3.5">
              <div
                data-testid="insar-step04-batch-status"
                className={cn(
                  "text-xs truncate",
                  activeStack || hasLinkedMintpyWorkspace
                    ? "font-medium text-sp-text-secondary"
                    : "text-sp-text-muted",
                )}
              >
                {activeStack
                  ? t("panels.hyp3.inversionSelectedBatchHint", { name: activeStack.name })
                  : hasLinkedMintpyWorkspace
                    ? t("panels.hyp3.inversionLinkedWorkspaceHint", {
                        name: linkedWorkspaceName,
                      })
                    : t("panels.hyp3.inversionNoBatchSelectedHint")}
              </div>

              <InsarStudyAreaPresetSelector
                presets={studyAreaPresets}
                selectedPresetId={selectedPresetId}
                band={selectedRadarBand}
                onChangeBand={handleChangeRadarBand}
                onSelectPreset={handleSelectStudyAreaPreset}
                solidEarthTides={solidEarthTides}
                onChangeSolidEarthTides={setSolidEarthTides}
                deramp={corrDeramp}
                onChangeDeramp={setCorrDeramp}
                topographicResidual={corrTopoRes}
                onChangeTopographicResidual={setCorrTopoRes}
                stepFuncDate={stepFuncDate}
                onChangeStepFuncDate={setStepFuncDate}
                tropoMethod={tropoMethod}
                unwrapErrorMethod={unwrapErrorMethod}
                coherenceThreshold={Number.parseFloat(coherenceThresholdText)}
                inversionWeightFunc={inversionWeightFunc}
                inversionMaskDataset={inversionMaskDataset}
                inversionMaskThreshold={inversionMaskThreshold ?? null}
                minTempCoh={Number.parseFloat(tempCohText)}
                unwrapErrorRamp={unwrapErrorRamp}
                unwrapConnCompMinArea={unwrapConnCompMinArea ?? null}
                unwrapErrorBridgePtsRadius={unwrapBridgePtsRadius ?? null}
                sourceKind={activeStack?.source_kind ?? null}
                nisarApplyIonosphere={nisarApplyIono}
              />

              {condaEnvs.length > 1 && (
                <div className="space-y-1" data-testid="insar-conda-env-picker">
                  <label className="text-[12px] font-medium text-sp-text-secondary">
                    {t("panels.hyp3.envMintpyLabel")}
                  </label>
                  <SpSelect
                    data-testid="insar-conda-env-select"
                    value={effectiveCondaPrefix ?? ""}
                    onChange={(v) => setSelectedCondaPrefix(v)}
                    options={condaEnvs.map((e) => ({
                      value: e.env_prefix,
                      label: `${e.name} (${e.geo_packages.join(",") || "py"})`,
                    }))}
                  />
                </div>
              )}

              <div
                data-testid="insar-step04-paired-coherence-ref"
                className="grid grid-cols-1 sm:grid-cols-2 gap-3"
              >
                <div className="space-y-1 min-w-0">
                  <div className="flex items-center justify-between gap-2">
                    <label
                      htmlFor="insar-coherence-thresh-input"
                      className="text-[12px] font-medium text-sp-text-secondary"
                    >
                      {t("panels.hyp3.inversionCoherenceThreshLabel")}
                    </label>
                  </div>
                  <input
                    id="insar-coherence-thresh-input"
                    data-testid="insar-coherence-thresh-input"
                    type="text"
                    value={coherenceThresholdText}
                    onChange={(e) => setCoherenceThresholdText(e.target.value)}
                    placeholder="0.4"
                    className="eo-settings-input h-8 w-full px-2.5 font-mono text-[12px] tabular-nums"
                  />
                </div>

                <div className="space-y-1 min-w-0">
                  <div className="flex items-center justify-between gap-2">
                    <label
                      htmlFor="insar-ref-lalo-input"
                      className="text-[12px] font-medium text-sp-text-secondary"
                    >
                      {t("panels.hyp3.inversionRefLaloLabel")}
                    </label>
                  </div>
                  <input
                    id="insar-ref-lalo-input"
                    data-testid="insar-ref-lalo-input"
                    type="text"
                    value={referenceLalo}
                    onChange={(e) => setReferenceLalo(e.target.value)}
                    placeholder="auto / 19.43, -99.13"
                    className="eo-settings-input h-8 w-full px-2.5 font-mono text-[12px] tabular-nums"
                  />
                </div>
              </div>

              {activeStack?.source_kind === "nisar_gunw" && (
                <section
                  data-testid="insar-nisar-gunw-params"
                  className="rounded-sp-sm border border-sp-accent-fill/30 bg-sp-selected/40 p-2.5 space-y-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[12px] font-semibold text-sp-text">
                      {t("panels.hyp3.nisarParamsTitle")}
                    </span>
                    <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary">
                      {t("panels.hyp3.manifestNisarIonoBadge")}
                    </span>
                  </div>
                  <label className="flex items-start gap-2 cursor-pointer select-none">
                    <input
                      type="checkbox"
                      data-testid="insar-nisar-iono-toggle"
                      checked={nisarApplyIono}
                      onChange={(e) => setNisarApplyIono(e.target.checked)}
                      className="mt-0.5 h-3.5 w-3.5 accent-sp-accent-fill"
                    />
                    <span className="space-y-0.5">
                      <span className="block text-[12px] font-medium text-sp-text">
                        {t("panels.hyp3.nisarIonoCorrectionLabel")}
                      </span>
                      <span className="block text-xs leading-relaxed text-sp-text-muted">
                        {t("panels.hyp3.nisarIonoCorrectionHint")}
                      </span>
                    </span>
                  </label>
                  <div className="grid grid-cols-2 gap-2">
                    <div className="space-y-1">
                      <label className="text-xs font-medium text-sp-text-secondary">
                        {t("panels.hyp3.nisarFrequencyLabel")}
                      </label>
                      <SpSelect
                        data-testid="insar-nisar-frequency-select"
                        value={nisarFrequency}
                        onChange={(value) => setNisarFrequency(value === "B" ? "B" : "A")}
                        options={[
                          { value: "A", label: t("panels.hyp3.nisarFrequencyA") },
                          { value: "B", label: t("panels.hyp3.nisarFrequencyB") },
                        ]}
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-xs font-medium text-sp-text-secondary">
                        {t("panels.hyp3.nisarPolarizationLabel")}
                      </label>
                      <SpSelect
                        data-testid="insar-nisar-polarization-select"
                        value={nisarPolarization}
                        onChange={(value) => setNisarPolarization(value)}
                        options={[
                          { value: "AUTO", label: t("panels.hyp3.nisarPolarizationAuto") },
                          { value: "HH", label: "HH" },
                          { value: "VV", label: "VV" },
                          { value: "HV", label: "HV" },
                          { value: "VH", label: "VH" },
                        ]}
                      />
                    </div>
                  </div>
                </section>
              )}

              <div
                data-testid="insar-step04-paired-tropo-unwrap"
                className="grid grid-cols-1 sm:grid-cols-2 gap-3 items-end"
              >
                <div className="space-y-1 min-w-0">
                  <div className="flex min-h-[26px] flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <label className="text-[12px] font-medium text-sp-text-secondary">
                        {t("panels.hyp3.inversionTropoMethodLabel")}
                      </label>
                    </div>
                    {onRecommendTropoMode && (
                      <InsarAssistantTrigger
                        scenario="tropo_mode"
                        onTrigger={onRecommendTropoMode}
                      />
                    )}
                  </div>
                  <SpSelect
                    data-testid="insar-tropo-method-select"
                    value={tropoMethod}
                    onChange={(value) => setTropoMethod(value as Hyp3MintpyTropoMethod)}
                    options={[
                      { value: "pyaps", label: t("panels.hyp3.inversionTropoPyaps") },
                      { value: "opera", label: t("panels.hyp3.inversionTropoOpera") },
                      { value: "gacos", label: t("panels.hyp3.inversionTropoGacos") },
                      { value: "height_correlation", label: t("panels.hyp3.inversionTropoHeightCorrelation") },
                      { value: "no", label: t("panels.hyp3.inversionTropoNo") },
                    ]}
                  />
                </div>

                <div className="space-y-1 min-w-0">
                  <div className="flex min-h-[26px] items-center justify-between gap-2">
                    <label className="text-[12px] font-medium text-sp-text-secondary">
                      {t("panels.hyp3.inversionUnwrapMethodLabel")}
                    </label>
                  </div>
                  <SpSelect
                    data-testid="insar-unwrap-method-select"
                    value={
                      unwrapErrorMethod === "bridging_phase_closure"
                        ? "bridging+phase_closure"
                        : unwrapErrorMethod
                    }
                    onChange={(value) =>
                      setUnwrapErrorMethod(
                        value as Hyp3MintpyUnwrapErrorMethod | "bridging+phase_closure",
                      )
                    }
                    options={[
                      { value: "no", label: t("panels.hyp3.inversionUnwrapNo") },
                      { value: "bridging", label: t("panels.hyp3.inversionUnwrapBridging") },
                      { value: "phase_closure", label: t("panels.hyp3.inversionUnwrapPhaseClosure") },
                      { value: "bridging+phase_closure", label: t("panels.hyp3.inversionUnwrapBridgingPhaseClosure") },
                    ]}
                  />
                </div>

                <div className="sm:col-span-2 space-y-2 min-w-0">
                  <p className="rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2.5 py-2 text-xs leading-relaxed text-sp-text-secondary">
                    {tropoMethod === "pyaps" && t("panels.hyp3.inversionTropoPyapsHint")}
                    {tropoMethod === "opera" && t("panels.hyp3.inversionTropoOperaHint")}
                    {tropoMethod === "gacos" && t("panels.hyp3.inversionTropoGacosHint")}
                    {tropoMethod === "height_correlation" && t("panels.hyp3.inversionTropoHeightHint")}
                    {tropoMethod === "no" && t("panels.hyp3.inversionTropoNoHint")}
                  </p>
                  {tropoMethod === "pyaps" && (
                    <div className="space-y-1.5" data-testid="insar-era5-stage-panel">
                      <button
                        type="button"
                        data-testid="insar-stage-era5-btn"
                        disabled={stagingEra5}
                        onClick={() => void handleStageEra5ViaArco()}
                        className="eo-settings-btn-secondary h-7 w-full px-2 text-xs whitespace-nowrap disabled:opacity-45"
                      >
                        {stagingEra5 ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" strokeWidth={1.75} />
                        ) : (
                          <Download className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                        )}
                        <span className="truncate">
                          {stagingEra5
                            ? t("panels.hyp3.weatherEra5StagingBtn")
                            : t("panels.hyp3.weatherEra5StageBtn")}
                        </span>
                      </button>
                      {era5StageError && (
                        <div
                          role="alert"
                          data-testid="insar-era5-stage-error"
                          className="rounded-sp-sm bg-sp-danger-bg px-2 py-1.5 text-xs text-sp-danger-text"
                        >
                          {era5StageError}
                        </div>
                      )}
                      {(() => {
                        const liveResolved = resolveWeatherQueryInputs();
                        const activePlan =
                          era5PlanState &&
                          liveResolved.ok &&
                          era5PlanState.snapshotKey === liveResolved.snapshotKey
                            ? era5PlanState
                            : null;
                        if (!activePlan) return null;
                          const planStatsText = t("panels.hyp3.weatherEra5PlanStats", {
                            arco: activePlan.plan.arco_epoch_count,
                            ecmwf: activePlan.plan.ecmwf_epoch_count,
                            cds: activePlan.plan.cds_epoch_count,
                            size: formatBytes(activePlan.plan.estimated_total_bytes),
                          });
                          const lastDotIdx = planStatsText.lastIndexOf(" · ");
                          const rawAttr = activePlan.plan.attribution || "";
                          const localizedAttr = /ARCO-ERA5/i.test(rawAttr)
                            ? t("panels.hyp3.weatherEra5AttributionArco")
                            : /ECMWF/i.test(rawAttr) && /CC-BY-4\.0/i.test(rawAttr)
                              ? t("panels.hyp3.weatherEra5AttributionEcmwf")
                              : rawAttr;
                          return (
                          <div
                            data-testid="insar-era5-stage-summary"
                            className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5 space-y-1 text-xs text-sp-text-secondary"
                          >
                            <div className="font-mono tabular-nums text-sp-text">
                              {lastDotIdx >= 0 ? (
                                <>
                                  <span>{planStatsText.slice(0, lastDotIdx + 3)}</span>
                                  <span className="whitespace-nowrap">
                                    {planStatsText.slice(lastDotIdx + 3)}
                                  </span>
                                </>
                              ) : (
                                planStatsText
                              )}
                            </div>
                            {activePlan.isDateEstimate && (
                              <div
                                data-testid="insar-era5-date-estimate-warning"
                                className="flex items-start gap-1 rounded-sp-sm bg-sp-warning-bg px-1.5 py-1 text-xs text-sp-warning-text"
                              >
                                <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" aria-hidden="true" />
                                <span>{t("panels.hyp3.weatherEra5DateEstimateWarning")}</span>
                              </div>
                            )}
                            <div className="text-xs text-sp-text-muted" title={rawAttr || undefined}>
                              {localizedAttr}
                            </div>
                          </div>
                        );
                      })()}
                    </div>
                  )}
                  {tropoMethod === "gacos" && (() => {
                    const baseDir = (
                      workspaceResult?.workspace_dir ||
                      activePipelineWs ||
                      workspaceDir
                    ).trim();
                    const sep = baseDir && baseDir.includes("\\") ? "\\" : "/";
                    const expectedGacosPath = baseDir
                      ? `${baseDir.replace(/[\\/]+$/, "")}${sep}GACOS`
                      : "<workspace>/GACOS";
                    return (
                      <div className="space-y-1.5" data-testid="insar-gacos-actions">
                        <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5 space-y-1">
                          <div className="text-xs text-sp-text-muted">
                            {t("panels.hyp3.inversionGacosDirLabel")}
                          </div>
                          <div className="flex items-center justify-between gap-1.5">
                            <code
                              data-testid="insar-gacos-expected-path"
                              title={expectedGacosPath}
                              className="font-mono text-xs text-sp-text truncate"
                            >
                              {expectedGacosPath}
                            </code>
                            {baseDir && (
                              <button
                                type="button"
                                data-testid="insar-copy-gacos-path-btn"
                                onClick={() => void handleCopyGacosPath()}
                                title={t("panels.hyp3.inversionGacosCopyPathBtn")}
                                aria-label={t("panels.hyp3.inversionGacosCopyPathBtn")}
                                className="eo-settings-btn-secondary h-6 px-1.5 text-xs shrink-0"
                              >
                                <Copy className="h-3 w-3 shrink-0" strokeWidth={1.75} />
                              </button>
                            )}
                          </div>
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          <button
                            type="button"
                            data-testid="insar-open-gacos-dir-btn"
                            disabled={!baseDir}
                            title={
                              baseDir
                                ? t("panels.hyp3.inversionOpenGacosDir")
                                : t("panels.hyp3.inversionGacosOpenDisabledTooltip")
                            }
                            onClick={() => void handleOpenGacosDir()}
                            className="eo-settings-btn-secondary h-7 flex-1 px-2 text-xs whitespace-nowrap disabled:opacity-45"
                          >
                            <FolderOpen className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                            <span className="truncate">{t("panels.hyp3.inversionOpenGacosDir")}</span>
                          </button>
                          {onOpenGacosRequest && (
                            <button
                              type="button"
                              data-testid="insar-open-gacos-request-btn"
                              onClick={onOpenGacosRequest}
                              className="eo-settings-btn-secondary h-7 flex-1 px-2 text-xs whitespace-nowrap"
                            >
                              <FolderOpen className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                              <span className="truncate">{t("panels.hyp3.inversionOpenGacosRequest")}</span>
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  })()}
                  {(unwrapErrorMethod === "bridging" ||
                    unwrapErrorMethod === "bridging_phase_closure" ||
                    unwrapErrorMethod === "bridging+phase_closure") && (
                    <p className="rounded-sp-sm border border-sp-status-warning/30 bg-sp-warning-bg px-2.5 py-2 text-xs leading-relaxed text-sp-warning-text">
                      {t("panels.hyp3.inversionUnwrapCaution")}
                    </p>
                  )}
                </div>
              </div>
            </div>

            {/* Single Unambiguous Primary Execution Footer */}
            <div className="shrink-0 border-t border-sp-line bg-sp-surface px-4 py-3 space-y-2">
              {!probingEnv && !hasMintpy && (
                <div
                  data-testid="insar-mintpy-blocking-hint"
                  className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2.5 py-2 text-xs text-sp-warning-text leading-relaxed space-y-1.5"
                >
                  <p>{t("panels.hyp3.inversionRuntimeBlockingHint")}</p>
                  <p className="text-sp-text-secondary">
                    {t("panels.hyp3.inversionMintpyQuickSetupHint")}
                  </p>
                  <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5">
                    <code className="min-w-0 flex-1 overflow-x-auto whitespace-nowrap font-mono text-xs text-sp-text">
                      conda create -n mintpy -c conda-forge mintpy
                    </code>
                    <button
                      type="button"
                      data-testid="insar-copy-mintpy-cmd-btn"
                      onClick={() => void handleCopyMintpyInstallCmd()}
                      title={t("panels.hyp3.inversionMintpyCopyCmdBtn")}
                      aria-label={t("panels.hyp3.inversionMintpyCopyCmdBtn")}
                      className="eo-settings-btn-secondary h-6 px-2 text-xs shrink-0"
                    >
                      <Copy className="h-3 w-3 shrink-0" strokeWidth={1.75} />
                    </button>
                  </div>
                </div>
              )}
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  data-testid="insar-run-mintpy-pipeline-btn"
                  disabled={!canRunMintpy}
                  onClick={() => void handleRunMintpyPipeline()}
                  className="eo-settings-btn-primary flex-1 h-9 text-[12.5px] disabled:opacity-45"
                >
                  {runningPipeline ? (
                    <RefreshCw className="h-3.5 w-3.5 animate-spin" strokeWidth={1.75} />
                  ) : (
                    <Play className="h-3.5 w-3.5" strokeWidth={1.75} />
                  )}
                  <span>
                    {runningPipeline
                      ? t("panels.hyp3.inversionRunningPipelineBtn")
                      : t("panels.hyp3.inversionRunPipelineBtn")}
                  </span>
                </button>

                {runningPipeline && (
                  <button
                    type="button"
                    data-testid="insar-cancel-mintpy-btn"
                    onClick={() => void handleCancelMintpy()}
                    className="eo-settings-btn-secondary h-9 px-3 text-[12px] text-sp-danger-text shrink-0"
                  >
                    <Square className="h-3.5 w-3.5" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.inversionCancelRunBtn")}</span>
                  </button>
                )}
                {onOpenRuntimeSettings && (
                  <button
                    type="button"
                    data-testid="insar-open-runtime-settings-btn"
                    onClick={onOpenRuntimeSettings}
                    title={t("panels.hyp3.inversionOpenRuntimeSettingsBtn")}
                    aria-label={t("panels.hyp3.inversionOpenRuntimeSettingsBtn")}
                    className="eo-settings-btn-secondary h-9 w-9 !px-0 shrink-0"
                  >
                    <Settings className="h-3.5 w-3.5" strokeWidth={1.75} />
                  </button>
                )}
                <button
                  type="button"
                  data-testid="insar-probe-env-btn"
                  disabled={probingEnv}
                  onClick={() => void runProbe()}
                  title={t("panels.hyp3.inversionRefreshEnvBtn")}
                  aria-label={t("panels.hyp3.inversionRefreshEnvBtn")}
                  className="eo-settings-btn-secondary h-9 w-9 !px-0 shrink-0"
                >
                  <RefreshCw
                    className={cn("h-3.5 w-3.5", probingEnv && "animate-spin")}
                    strokeWidth={1.75}
                  />
                </button>
              </div>
            </div>
          </aside>
          )}

          {/* Right Spacious Column: Authoritative Vertical 7-Stage MintPy Execution Timeline */}
          <div
            data-testid="insar-step04-right-pane"
            className={cn(
              "min-w-0 @5xl:h-full @5xl:min-h-0 @5xl:overflow-y-auto space-y-3.5",
              step04LeftPaneOpen
                ? "@5xl:col-span-6"
                : "@5xl:col-span-12 mx-auto w-full max-w-[1080px]",
            )}
          >
            {(pipelineError || pipelinePrescription) && (
              <div
                role="alert"
                data-testid="insar-pipeline-error-alert"
                className="flex flex-wrap items-start justify-between gap-2 rounded-sp-md border border-sp-line bg-sp-danger-bg px-3 py-2.5 text-xs text-sp-danger-text"
              >
                <div className="flex items-start gap-2 min-w-0 flex-1">
                  <AlertTriangle className="h-4 w-4 shrink-0" />
                  <div className="space-y-1">
                    {pipelinePrescription ? (
                      <>
                        <div className="font-bold">
                          [{pipelinePrescription.code}] {pipelinePrescription.summary}
                        </div>
                        <div>{pipelinePrescription.actionable_fix}</div>
                      </>
                    ) : (
                      <div>{pipelineError}</div>
                    )}
                  </div>
                </div>
                {onDiagnosePipelineError && (
                  <InsarAssistantTrigger
                    scenario="pipeline_error"
                    onTrigger={() =>
                      onDiagnosePipelineError(
                        pipelinePrescription
                          ? `[${sanitizeInsarLiveContextText(pipelinePrescription.code, 48)}] ${sanitizeInsarLiveContextText(pipelinePrescription.summary, 180)}`
                          : sanitizeInsarLiveContextText(pipelineError ?? "", 180),
                      )
                    }
                  />
                )}
              </div>
            )}

            {step04RunCompleted && (
              <section
                data-testid="insar-step04-completion-summary"
                className="rounded-sp-md border border-sp-line bg-sp-card p-3.5 space-y-3"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0 space-y-0.5">
                    <h2 className="text-[13px] font-bold text-sp-text">
                      {t("panels.hyp3.step04CompletionTitle")}
                    </h2>
                    <p className="text-xs text-sp-text-muted" data-testid="insar-step04-elapsed">
                      {t("panels.hyp3.step04ElapsedLabel", {
                        seconds: (step04ElapsedMs / 1000).toFixed(1),
                      })}
                    </p>
                  </div>
                  <button
                    type="button"
                    data-testid="insar-step04-next-btn"
                    onClick={() => selectSubStep("05")}
                    className="eo-settings-btn-primary h-8 px-3.5 text-[12px] whitespace-nowrap"
                  >
                    <span>{t("panels.hyp3.step04NextToResultsBtn")}</span>
                    <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
                  </button>
                </div>
                <InsarModeQualityCard verdict={modeQualityVerdict} />
              </section>
            )}

            <section
              data-testid="insar-pipeline-status-card"
              className="rounded-sp-md border border-sp-line bg-sp-card p-4 space-y-3"
            >
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-line pb-2.5">
                <div className="space-y-0.5">
                  <h2 className="text-[13px] font-bold text-sp-text">
                    {t("panels.hyp3.inversionMintpyStepsLabel")}
                  </h2>
                  <p className="text-xs text-sp-text-muted">
                    {t("panels.hyp3.inversionModeMintpyDesc")}
                  </p>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {pipelineStatus?.timeseries_base_sha256 && (
                    <span
                      title={`timeseries_base.h5 SHA-256: ${pipelineStatus.timeseries_base_sha256}`}
                      className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs text-sp-text-muted tabular-nums"
                    >
                      base {pipelineStatus.timeseries_base_sha256.slice(0, 12)}
                    </span>
                  )}
                  {effectiveRunState !== "idle" ? (
                    <span
                      data-testid="insar-pipeline-state-badge"
                      className={cn(
                        "rounded-sp-sm px-2 py-0.5 font-mono text-xs font-semibold tabular-nums",
                        effectiveRunState === "completed"
                          ? "bg-sp-success-bg text-sp-success-text"
                          : effectiveRunState === "failed"
                            ? "bg-sp-danger-bg text-sp-danger-text"
                            : effectiveRunState === "cancelled"
                              ? "border border-sp-line bg-sp-surface text-sp-text-muted"
                              : "bg-sp-warning-bg text-sp-warning-text"
                      )}
                    >
                      {effectiveRunState === "completed" && totalStageDurationMs > 0
                        ? `${(totalStageDurationMs / 1000).toFixed(2)}s`
                        : pipelineStateLabel}
                    </span>
                  ) : (
                    <span className="text-xs text-sp-text-muted">
                      {t("panels.hyp3.pipelineStagesCountBadge", {
                        count: String(INSAR_PIPELINE_DISPLAY_STAGES.length),
                      })}
                    </span>
                  )}
                </div>
              </div>

              <ol
                data-testid="insar-pipeline-vertical-steps"
                className="relative ml-3 pl-4 border-l border-sp-line space-y-2"
              >
                {displayPipelineStages.map((stepMeta, idx) => {
                  const stepState = stepMeta.stepState;
                  const statusLabel =
                    stepState === "running"
                      ? t("panels.hyp3.pipelineStatusRunning")
                      : stepState === "skipped"
                        ? t("panels.hyp3.pipelineStatusSkipped")
                      : stepState === "cancelled"
                        ? t("panels.hyp3.pipelineStatusCancelled")
                        : stepState === "cached"
                          ? t("panels.hyp3.pipelineStatusCached")
                          : stepState === "completed"
                            ? stepMeta.key === "correct_troposphere" && tropoMethod === "no"
                              ? t("panels.hyp3.pipelineStatusSkipped")
                              : stepMeta.durationMs
                                ? stepMeta.durationMs >= 1000
                                  ? formatPipelineDuration(stepMeta.durationMs)
                                  : `${stepMeta.durationMs}ms`
                                : t("panels.hyp3.pipelineStatusCompleted")
                            : stepState === "failed"
                              ? t("panels.hyp3.pipelineStatusFailed")
                              : t("panels.hyp3.pipelineStatusPending");

                  return (
                    <li
                      key={stepMeta.key}
                      data-testid={`insar-pipeline-step-${stepMeta.key}`}
                      data-step-state={stepState}
                      onClick={() => setSelectedLogStageKey(stepMeta.key)}
                      className={cn(
                        "flex items-center justify-between gap-3 rounded-sp-sm border px-3 py-2.5 transition-colors cursor-pointer",
                        stepState === "running"
                          ? "border-sp-accent-fill bg-sp-selected"
                          : stepState === "failed"
                            ? "border-sp-line bg-sp-danger-bg/60"
                            : stepState === "cancelled"
                              ? "border-sp-line bg-sp-warning-bg/50"
                              : selectedLogStageKey === stepMeta.key
                                ? "border-sp-text-muted bg-sp-hover"
                                : "border-sp-line bg-sp-surface"
                      )}
                    >
                      <div className="flex items-center gap-2.5 min-w-0">
                        <span className="shrink-0">
                          {stepState === "completed" || stepState === "cached" ? (
                            <CheckCircle2
                              className="h-4 w-4 text-sp-success-text"
                              strokeWidth={1.75}
                            />
                          ) : stepState === "skipped" ? (
                            <Minus
                              className="h-4 w-4 text-sp-text-muted"
                              strokeWidth={1.75}
                            />
                          ) : stepState === "running" ? (
                            <Loader2
                              className="h-4 w-4 text-sp-text animate-spin"
                              strokeWidth={1.75}
                            />
                          ) : stepState === "cancelled" ? (
                            <Square
                              className="h-4 w-4 text-sp-warning-text"
                              strokeWidth={1.75}
                            />
                          ) : stepState === "failed" ? (
                            <AlertTriangle
                              className="h-4 w-4 text-sp-danger-text"
                              strokeWidth={1.75}
                            />
                          ) : (
                            <span className="inline-flex h-5 w-5 items-center justify-center rounded-full border border-sp-line bg-sp-canvas font-mono text-xs font-semibold text-sp-text-muted tabular-nums">
                              {String(idx + 1).padStart(2, "0")}
                            </span>
                          )}
                        </span>
                        <div className="min-w-0">
                          <div
                            className={cn(
                              "text-[12.5px] truncate",
                              stepState === "pending" || stepState === "skipped"
                                ? "text-sp-text-secondary"
                                : "font-semibold text-sp-text"
                            )}
                          >
                            {stepMeta.label}
                          </div>
                          <div className="text-xs text-sp-text-muted truncate" title={stepMeta.roleLabel}>
                            {stepMeta.roleLabel}
                          </div>
                        </div>
                      </div>

                      <span
                        className={cn(
                          "font-mono text-xs tabular-nums shrink-0",
                          stepState === "completed" || stepState === "cached"
                            ? "text-sp-success-text font-semibold"
                            : stepState === "skipped"
                              ? "text-sp-text-muted font-semibold"
                            : stepState === "running"
                              ? "text-sp-text font-semibold"
                              : stepState === "cancelled"
                                ? "text-sp-warning-text font-semibold"
                                : stepState === "failed"
                                  ? "text-sp-danger-text font-semibold"
                                  : "text-sp-text-muted"
                        )}
                      >
                        {statusLabel}
                      </span>
                    </li>
                  );
                })}
              </ol>

              <InsarLogDrawer
                logs={pipelineStatus?.logs_tail ?? []}
                logsByStep={pipelineStatus?.logs_by_step}
                workspaceDir={activePipelineWs || null}
                selectedStageKey={selectedLogStageKey}
              />
            </section>
          </div>
          </div>
          </div>
        </div>
      )}

      {/* MODULE 05: Full-Width Analytical Deformation Results & Export Canvas */}
      {currentStep === "05" && (() => {
        const isDinsarView = workflowFamily === "dinsar";
        const showSbasResult = !isDinsarView && Boolean(overviewData && activePipelineWs);
        const showDinsarResult = isDinsarView && Boolean(activeDinsarPair);

        return (
        <div
          data-testid="insar-module-05-view"
          className="flex-1 min-h-0 overflow-y-auto p-4 lg:p-5 pb-6 bg-sp-surface @container"
        >
          {showSbasResult && overviewData ? (
            <div
              data-testid="insar-step05-sbas-container"
              className="mx-auto w-full max-w-[1440px]"
            >
            <InsarMintpyResultPanel
              bottomSlot={
                <InsarTimeSeriesDrawer
                  pixelData={pixelData}
                  referencePixel={drawerReferencePixel}
                  onSetReferencePixel={(ref) => {
                    setDrawerReferencePixel(ref);
                    if (
                      activePipelineWs &&
                      lastPickedCoords &&
                      isFiniteNumber(ref.lat) &&
                      isFiniteNumber(ref.lon)
                    ) {
                      void loadPixelSeries(
                        activePipelineWs,
                        lastPickedCoords.row,
                        lastPickedCoords.col,
                        fitModel,
                        drawerStepDate,
                        ref,
                      );
                    }
                  }}
                  onResetReferencePixel={() => {
                    setDrawerReferencePixel(null);
                    if (activePipelineWs && lastPickedCoords) {
                      void loadPixelSeries(
                        activePipelineWs,
                        lastPickedCoords.row,
                        lastPickedCoords.col,
                        fitModel,
                        drawerStepDate,
                        null,
                      );
                    }
                  }}
                  workspaceDir={activeTsTarget?.workspace_dir ?? null}
                  mintpyRelDir={activeMintpyRelDir}
                  condaEnvPath={effectiveCondaPrefix}
                  onChangeActiveTab={(tab) => {
                    if (tab !== "profile" && pickingTransectEndpoint !== null) {
                      setPickingTransectEndpoint(null);
                    }
                  }}
                  fitModel={fitModel}
                  onChangeFitModel={(m) => {
                    setFitModel(m);
                    if (activePipelineWs && lastPickedCoords) {
                      if (m !== "linear_step" || normalizeYyyyMmDd(drawerStepDate)) {
                        void loadPixelSeries(activePipelineWs, lastPickedCoords.row, lastPickedCoords.col, m);
                      }
                    }
                  }}
                  stepDate={drawerStepDate}
                  appliedStepDate={appliedPixelSig?.stepDate ?? null}
                  onChangeStepDate={(d) => {
                    setDrawerStepDate(d);
                    if (
                      fitModel === "linear_step" &&
                      normalizeYyyyMmDd(d) &&
                      activePipelineWs &&
                      lastPickedCoords
                    ) {
                      void loadPixelSeries(
                        activePipelineWs,
                        lastPickedCoords.row,
                        lastPickedCoords.col,
                        "linear_step",
                        d,
                      );
                    }
                  }}
                  transectStart={transectStart}
                  transectEnd={transectEnd}
                  onChangeTransectStart={setTransectStart}
                  onChangeTransectEnd={setTransectEnd}
                  pickingTransectEndpoint={pickingTransectEndpoint}
                  onRequestPickTransectEndpoint={setPickingTransectEndpoint}
                  pinnedPoints={pinnedPixels}
                  onChangePinnedPoints={setPinnedPixels}
                  atmosphericSeries={atmosphericSeries}
                />
              }
              pinnedPoints={pinnedPixels}
              onChangePinnedPoints={setPinnedPixels}
              hideInlinePixelTimeSeries={Boolean(
                pixelData?.status === "ok" &&
                  Array.isArray(pixelData.dates) &&
                  Array.isArray(pixelData.corrected_mm) &&
                  pixelData.dates.length > 0,
              )}
              workspaceDir={activePipelineWs}
              overview={overviewData}
              pixelData={effectiveStep05PixelData}
              correctionsReport={correctionsReport}
              weatherReport={weatherReport}
              queryingPixel={queryingPixel}
              applyingCorrections={applyingCorrections}
              applyCorrectionsDisabled={step05HasBlockingRedline}
              checkingWeather={checkingWeather}
              onLoadStagedEra5Files={() => void handleLoadStagedEra5Files()}
              loadingStagedEra5={loadingStagedEra5}
              stagedEra5Count={stagedEra5Files.length}
              onCrosscheckGacosEra5={() => void handleCrosscheckGacosEra5()}
              crosscheckingGacos={crosscheckingGacos}
              gacosCrosscheckDisabled={gacosCrosscheckDisabled}
              gacosCrosscheckDisabledHint={gacosCrosscheckDisabledHint}
              gacosCrosscheckResult={gacosCrosscheckResult}
              gacosCrosscheckError={gacosCrosscheckError}
              stagedEra5Notice={stagedEra5Notice}
              exportingFormat={exportingFormat}
              deramp={corrDeramp}
              troposphere={step05EffectiveTropo}
              troposphereLocked={Boolean(pipelineStatus)}
              troposphereUnknown={step05TropoUnknown}
              topographicResidual={corrTopoRes}
              tempCohThreshold={tempCohText}
              referenceLalo={corrRefLalo}
              referenceDate={corrRefDate}
              fitModel={fitModel === "linear_seasonal" ? "linear_seasonal" : "linear"}
              onChangeDeramp={setCorrDeramp}
              onChangeTroposphere={(value) => setTropoMethod(value as Hyp3MintpyTropoMethod)}
              onChangeTopographicResidual={setCorrTopoRes}
              onChangeTempCohThreshold={setTempCohText}
              onChangeReferenceLalo={setCorrRefLalo}
              onChangeReferenceDate={setCorrRefDate}
              onInterpretResults={onInterpretResults}
              onChangeFitModel={(m) => {
                setFitModel(m);
                if (activePipelineWs && lastPickedCoords) {
                  void loadPixelSeries(activePipelineWs, lastPickedCoords.row, lastPickedCoords.col, m);
                }
              }}
              onPickPixel={(row, col) => {
                if (activePipelineWs) {
                  void loadPixelSeries(activePipelineWs, row, col);
                }
              }}
              onPickLatLon={(lat, lon) => {
                if (pickingTransectEndpoint === "start") {
                  setTransectStart({ lat, lon });
                  setPickingTransectEndpoint("end");
                  return;
                }
                if (pickingTransectEndpoint === "end") {
                  setTransectEnd({ lat, lon });
                  setPickingTransectEndpoint(null);
                  return;
                }
                if (activePipelineWs) {
                  void loadPixelByLatLon(activePipelineWs, lat, lon);
                }
              }}
              transectStart={transectStart}
              transectEnd={transectEnd}
              onApplyCorrections={() => void handleReapplyCorrections()}
              onCheckWeather={() => void handleCheckWeather()}
              onExportFormat={(fmt) => void handleExportFormat(fmt)}
              lastExportInfo={lastExportInfo}
              onPreviewExportOnMap={onPreviewExportOnMap}
              onReturnToStep04={() => selectSubStep("04")}
              mapActive={active && pageActive && currentStep === "05"}
              velocityColormap={velocityColormap}
              velocityMinSpatialCoh={velocityMinSpatialCoh}
              velocityVabsOverride={velocityVabsOverride}
              velocityStretchMode={velocityStretchMode}
              velocityVminOverride={velocityVminOverride}
              velocityVmaxOverride={velocityVmaxOverride}
              requestedVelocityColormap={requestedDisplayState.colormap}
              requestedVelocityStretchMode={requestedDisplayState.stretchMode}
              requestedVelocityVabsOverride={requestedDisplayState.vabsOverrideMmYr}
              requestedVelocityVminOverride={requestedDisplayState.vminOverrideMmYr}
              requestedVelocityVmaxOverride={requestedDisplayState.vmaxOverrideMmYr}
              onChangeVelocityDisplay={handleStep05VelocityDisplayChange}
              condaEnvPath={effectiveCondaPrefix}
              stackId={effectiveStack?.stack_id ?? null}
              stackName={effectiveStack?.name ?? null}
              sourceKind={effectiveStack?.source_kind ?? "hyp3"}
              deformationTifPath={
                lastExportInfo?.format === "geotiff"
                  ? lastExportInfo.output_path
                  : null
              }
              onPushToMap={
                onPushToMap
                  ? () => {
                      const layer = buildInsarMapOverlayFromResult({
                        overview: overviewData,
                        workspaceDir: activePipelineWs,
                        condaEnvPath: effectiveCondaPrefix,
                        stackId: effectiveStack?.stack_id ?? null,
                        stackName: effectiveStack?.name ?? null,
                        sourceKind: effectiveStack?.source_kind ?? "hyp3",
                        pipelineStatus,
                        deramp: corrDeramp,
                        troposphere: pipelineStatus ? executedTropo : tropoMethod,
                        correctionsTroposphere: correctionsReport?.troposphere,
                        executedTroposphere: pipelineStatus ? executedTropo : undefined,
                        topographicResidual: corrTopoRes,
                        deformationTifPath:
                          lastExportInfo?.format === "geotiff"
                            ? lastExportInfo.output_path
                            : null,
                      });
                      if (layer) {
                        onPushToMap(layer);
                      }
                    }
                  : undefined
              }
            />
            </div>
          ) : showDinsarResult && activeDinsarPair ? (
            <div
              data-testid="insar-step05-dinsar-summary-card"
              className="mx-auto w-full max-w-[1280px] rounded-sp-md border border-sp-line bg-sp-card p-5 lg:p-6"
            >
              <div
                data-testid="insar-step05-dinsar-hero-grid"
                className="grid grid-cols-1 @5xl:grid-cols-12 gap-6 items-start"
              >
                {/* Left Column: Header metadata + Large crisp D-InSAR preview image */}
                <div className="@5xl:col-span-7 space-y-3 min-w-0">
                  <div className="space-y-0.5 min-w-0">
                    <h2 className="text-sm font-semibold text-sp-text">
                      {t("panels.hyp3.dinsarSummaryCardTitle")}
                    </h2>
                    <p className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
                      {activeDinsarPair.reference_date && activeDinsarPair.secondary_date
                        ? `${activeDinsarPair.reference_date} → ${activeDinsarPair.secondary_date}`
                        : activeDinsarPair.pair_id}
                      {activeDinsarPair.pass_direction ? ` · ${activeDinsarPair.pass_direction}` : ""}
                    </p>
                  </div>

                  {typeof activeDinsarPair.overlay_data_url === "string" &&
                    /^data:image\/png;base64,[A-Za-z0-9+/=]+$/.test(
                      activeDinsarPair.overlay_data_url.trim(),
                    ) && (
                      <img
                        src={activeDinsarPair.overlay_data_url}
                        alt={activeDinsarPair.pair_id}
                        data-testid="insar-step05-dinsar-preview-img"
                        className="w-full max-h-[460px] object-contain rounded-sp-sm border border-sp-line bg-sp-canvas"
                      />
                    )}
                </div>

                {/* Right Column: Prominent CTA + 2x2 KPI metrics + compact HyP3 loader */}
                <div className="@5xl:col-span-5 space-y-4 min-w-0 flex flex-col">
                  {onReopenActiveDinsarMap && (
                    <button
                      type="button"
                      data-testid="insar-step05-reopen-dinsar-map-btn"
                      onClick={onReopenActiveDinsarMap}
                      className="eo-settings-btn-primary h-9 w-full px-4 text-xs font-medium whitespace-nowrap inline-flex items-center justify-center gap-1.5"
                    >
                      <MapIcon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                      <span>{t("panels.hyp3.dinsarReopenOnMapBtn")}</span>
                    </button>
                  )}

                  <div
                    data-testid="insar-step05-dinsar-kpi-grid"
                    className="grid grid-cols-2 gap-3 text-xs tabular-nums"
                  >
                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2.5">
                      <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricRange")}</div>
                      <div className="mt-0.5 font-mono font-semibold text-sp-text">
                        {typeof activeDinsarPair.stats?.min_mm === "number"
                          ? activeDinsarPair.stats.min_mm.toFixed(1)
                          : "—"}{" "}
                        ..{" "}
                        {typeof activeDinsarPair.stats?.max_mm === "number"
                          ? activeDinsarPair.stats.max_mm.toFixed(1)
                          : "—"}
                      </div>
                      {typeof activeDinsarPair.stats?.p98_mm === "number" && (
                        <div className="font-mono text-sp-text-muted">
                          p98: {activeDinsarPair.stats.p98_mm.toFixed(1)} mm
                        </div>
                      )}
                    </div>
                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2.5">
                      <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricMedianCoh")}</div>
                      <div className="mt-0.5 font-mono font-semibold text-sp-text">
                        {typeof activeDinsarPair.stats?.median_coherence === "number"
                          ? activeDinsarPair.stats.median_coherence.toFixed(3)
                          : "—"}
                      </div>
                    </div>
                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2.5">
                      <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricBaseline")}</div>
                      <div className="mt-0.5 font-mono font-semibold text-sp-text truncate">
                        {typeof activeDinsarPair.baseline_m === "number"
                          ? `${activeDinsarPair.baseline_m.toFixed(1)} m`
                          : "—"}
                        {activeDinsarPair.pass_direction ? ` · ${activeDinsarPair.pass_direction}` : ""}
                      </div>
                    </div>
                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2.5">
                      <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricRefPoint")}</div>
                      <div className="mt-0.5 font-mono font-semibold text-sp-text truncate">
                        {activeDinsarPair.reference_lat != null && activeDinsarPair.reference_lon != null
                          ? `${activeDinsarPair.reference_lat.toFixed(3)}, ${activeDinsarPair.reference_lon.toFixed(3)}`
                          : "—"}
                      </div>
                    </div>
                  </div>

                  {onOpenLocalHyp3DinsarPair && (
                    <div
                      data-testid="insar-step05-hyp3-pair-bar"
                      className="rounded-sp-md border border-sp-line bg-sp-canvas p-3 space-y-2"
                    >
                      <div className="text-xs font-medium text-sp-text">
                        {t("panels.hyp3.openLocalHyp3PairBtn")}
                      </div>
                      <div className="relative">
                        <input
                          type="text"
                          data-testid="insar-step05-hyp3-pair-input"
                          value={dinsarQuickPathText}
                          onChange={(e) => setDinsarQuickPathText(e.target.value)}
                          onFocus={() => setDinsarQuickPathFocused(true)}
                          onBlur={() => setDinsarQuickPathFocused(false)}
                          placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                          title={dinsarQuickPathText || undefined}
                          className={cn(
                            "eo-settings-input h-8 w-full px-2.5 font-mono text-xs",
                            !dinsarQuickPathFocused &&
                              dinsarQuickPathText.trim() &&
                              "text-transparent caret-transparent",
                          )}
                        />
                        {!dinsarQuickPathFocused && dinsarQuickPathText.trim() && (
                          <div
                            data-testid="insar-step05-hyp3-pair-path-display"
                            aria-hidden="true"
                            className="pointer-events-none absolute inset-0 flex items-center px-2.5 font-mono text-xs text-sp-text"
                          >
                            <MiddleTruncateText
                              text={dinsarQuickPathText}
                              suffixLength={28}
                              title={dinsarQuickPathText}
                              className="w-full"
                            />
                          </div>
                        )}
                      </div>
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            data-testid="insar-step05-hyp3-pair-browse-folder-btn"
                            disabled={openingLocalHyp3Pair}
                            onClick={async () => {
                              if (!isTauriDesktopHost()) return;
                              const picked = await pickDirectory(t("panels.hyp3.openLocalHyp3PairBtn"));
                              if (picked?.ok && picked.path) {
                                setDinsarQuickPathText(picked.path);
                                setDinsarQuickPathFocused(false);
                                void onOpenLocalHyp3DinsarPair(picked.path);
                              }
                            }}
                            className="eo-settings-btn-secondary h-7 px-2 text-xs"
                          >
                            {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                          </button>
                          <button
                            type="button"
                            data-testid="insar-step05-hyp3-pair-browse-zip-btn"
                            disabled={openingLocalHyp3Pair}
                            onClick={async () => {
                              if (!isTauriDesktopHost()) return;
                              const picked = await pickOpenFile(
                                t("panels.hyp3.openLocalHyp3PairBtn"),
                                ["zip"],
                              );
                              if (picked?.ok && picked.path) {
                                setDinsarQuickPathText(picked.path);
                                setDinsarQuickPathFocused(false);
                                void onOpenLocalHyp3DinsarPair(picked.path);
                              }
                            }}
                            className="eo-settings-btn-secondary h-7 px-2 text-xs"
                          >
                            {t("panels.hyp3.openLocalHyp3PairBrowseZip")}
                          </button>
                        </div>
                        <button
                          type="button"
                          data-testid="insar-step05-hyp3-pair-submit-btn"
                          disabled={openingLocalHyp3Pair || !dinsarQuickPathText.trim()}
                          onClick={() => {
                            setDinsarQuickPathFocused(false);
                            void onOpenLocalHyp3DinsarPair(dinsarQuickPathText.trim());
                          }}
                          className="eo-settings-btn-secondary h-7 px-3 text-xs disabled:opacity-45"
                        >
                          {openingLocalHyp3Pair && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                          <span>{t("panels.hyp3.openLocalHyp3PairSubmit")}</span>
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              </div>
            </div>
          ) : (
            <div className="h-full flex flex-col items-center justify-center py-12 gap-3">
              <EmptyState
                kind="first-use"
                size="page"
                visual={<EmptyStateIcon name="layers" size={48} />}
                title={
                  isDinsarView
                    ? t("panels.hyp3.step05DinsarEmptyTitle")
                    : t("panels.hyp3.step05EmptyTitle")
                }
                description={
                  isDinsarView
                    ? t("panels.hyp3.step05DinsarEmptyDesc")
                    : t("panels.hyp3.step05EmptyDesc")
                }
                primaryAction={{
                  label: isDinsarView
                    ? t("panels.hyp3.step05DinsarEmptyCtaBtn")
                    : t("panels.hyp3.step05BackToPipelineBtn"),
                  onClick: () => {
                    if (isDinsarView && onGoToJobs) {
                      onGoToJobs();
                    } else if (isDinsarView) {
                      selectSubStep("03");
                    } else {
                      selectSubStep("04");
                    }
                  },
                  testId: isDinsarView
                    ? "insar-step05-dinsar-goto-jobs-btn"
                    : "insar-step05-goto-pipeline-btn",
                }}
              />
              {onOpenLocalHyp3DinsarPair && (
                <div className="flex flex-col items-center gap-2 w-full max-w-md px-4">
                  <button
                    type="button"
                    data-testid="insar-step05-open-hyp3-pair-btn"
                    onClick={() => setDinsarQuickImportOpen((prev) => !prev)}
                    className="eo-settings-btn-secondary h-8 px-3 text-xs whitespace-nowrap inline-flex items-center gap-1.5"
                  >
                    <FolderOpen className="h-3.5 w-3.5 shrink-0" />
                    <span>{t("panels.hyp3.openLocalHyp3PairBtn")}</span>
                  </button>
                  {dinsarQuickImportOpen && (
                    <div
                      data-testid="insar-step05-hyp3-pair-bar"
                      className="w-full rounded-sp-md border border-sp-line bg-sp-canvas p-2.5 space-y-2"
                    >
                      <div className="relative">
                        <input
                          type="text"
                          data-testid="insar-step05-hyp3-pair-input"
                          value={dinsarQuickPathText}
                          onChange={(e) => setDinsarQuickPathText(e.target.value)}
                          onFocus={() => setDinsarQuickPathFocused(true)}
                          onBlur={() => setDinsarQuickPathFocused(false)}
                          placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                          title={dinsarQuickPathText || undefined}
                          className={cn(
                            "eo-settings-input h-8 w-full px-2.5 font-mono text-xs",
                            !dinsarQuickPathFocused &&
                              dinsarQuickPathText.trim() &&
                              "text-transparent caret-transparent",
                          )}
                        />
                        {!dinsarQuickPathFocused && dinsarQuickPathText.trim() && (
                          <div
                            data-testid="insar-step05-hyp3-pair-path-display"
                            aria-hidden="true"
                            className="pointer-events-none absolute inset-0 flex items-center px-2.5 font-mono text-xs text-sp-text"
                          >
                            <MiddleTruncateText
                              text={dinsarQuickPathText}
                              suffixLength={28}
                              title={dinsarQuickPathText}
                              className="w-full"
                            />
                          </div>
                        )}
                      </div>
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            data-testid="insar-step05-hyp3-pair-browse-folder-btn"
                            disabled={openingLocalHyp3Pair}
                            onClick={async () => {
                              if (!isTauriDesktopHost()) return;
                              const picked = await pickDirectory(
                                t("panels.hyp3.openLocalHyp3PairBtn"),
                              );
                              if (picked?.ok && picked.path) {
                                setDinsarQuickPathText(picked.path);
                                setDinsarQuickPathFocused(false);
                                void onOpenLocalHyp3DinsarPair(picked.path);
                              }
                            }}
                            className="eo-settings-btn-secondary h-7 px-2 text-xs"
                          >
                            {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                          </button>
                          <button
                            type="button"
                            data-testid="insar-step05-hyp3-pair-browse-zip-btn"
                            disabled={openingLocalHyp3Pair}
                            onClick={async () => {
                              if (!isTauriDesktopHost()) return;
                              const picked = await pickOpenFile(
                                t("panels.hyp3.openLocalHyp3PairBtn"),
                                ["zip"],
                              );
                              if (picked?.ok && picked.path) {
                                setDinsarQuickPathText(picked.path);
                                setDinsarQuickPathFocused(false);
                                void onOpenLocalHyp3DinsarPair(picked.path);
                              }
                            }}
                            className="eo-settings-btn-secondary h-7 px-2 text-xs"
                          >
                            {t("panels.hyp3.openLocalHyp3PairBrowseZip")}
                          </button>
                        </div>
                        <button
                          type="button"
                          data-testid="insar-step05-hyp3-pair-submit-btn"
                          disabled={openingLocalHyp3Pair || !dinsarQuickPathText.trim()}
                          onClick={() => {
                            setDinsarQuickPathFocused(false);
                            void onOpenLocalHyp3DinsarPair(dinsarQuickPathText.trim());
                          }}
                          className="eo-settings-btn-primary h-7 px-3 text-xs disabled:opacity-45"
                        >
                          {openingLocalHyp3Pair && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                          <span>{t("panels.hyp3.openLocalHyp3PairSubmit")}</span>
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          {/* CF-1.8 Data Cube launcher reachable in BOTH empty AND populated Module 05 */}
          {cfGridInspection && (
            <div
              data-testid="insar-step05-cf-grid-container"
              className={cn(
                "mx-auto mt-4 flex w-full flex-col items-start gap-2",
                showDinsarResult ? "max-w-[1280px]" : "max-w-[1440px]",
              )}
            >
              {!cfGridPanelOpen && (
                <button
                  type="button"
                  data-testid="insar-step05-cf-grid-toggle-btn"
                  onClick={() => setCfGridPanelOpen(true)}
                  className="eo-settings-btn-secondary h-8 px-3 text-xs whitespace-nowrap inline-flex items-center gap-1.5"
                >
                  <Layers className="h-3.5 w-3.5 shrink-0" />
                  <span>{t("panels.cfGrid.panelTitle")}</span>
                </button>
              )}
              {cfGridPanelOpen && (
                <InsarCfGridMountPanel
                  workspaceDir={cfGridResolvedWorkspaceDir}
                  mapWorkspaceId="manual"
                  ownerContext="insar"
                  floating={false}
                  activeTarget={cfGridInspection.activeTarget}
                  getSelectionIntentRev={cfGridInspection.getSelectionIntentRev}
                  onSelectInspectSource={handleSelectCfGridInspectSource}
                  onClearInspectSourceIfMatches={cfGridInspection.clearTargetIfMatches}
                  onOpenDrawer={cfGridInspection.openDrawer}
                  onClose={() => setCfGridPanelOpen(false)}
                  className="w-full max-w-3xl"
                />
              )}
              {cfGridInspection.drawerOpen &&
                cfGridInspection.activeTarget &&
                cfGridInspection.activeSource && (
                  <div className="w-full space-y-1.5">
                    {cfGridInspection.pointLoading && (
                      <div
                        data-testid="cf-grid-point-loading"
                        className="rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-1.5 text-xs text-sp-text-secondary"
                      >
                        {t("panels.cfGrid.queryLoading")}
                      </div>
                    )}
                    {cfGridInspection.pointError && (
                      <div
                        role="alert"
                        data-testid="cf-grid-point-error"
                        className="rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-3 py-1.5 text-xs text-sp-danger-text"
                      >
                        {t("panels.cfGrid.queryErrorPrefix", {
                          message: cfGridInspection.pointError,
                        })}
                      </div>
                    )}
                    <InsarTimeSeriesDrawer
                      workspaceDir={cfGridInspection.activeTarget.workspaceDir}
                      source={cfGridInspection.activeSource}
                      pixelData={cfGridInspection.pixelData}
                      emptyHint={t("panels.cfGrid.module05EmptyHint")}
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
                      onRequestPickTransectEndpoint={
                        onNavigateToMap ? handleRequestCfTransectPick : undefined
                      }
                      onClose={cfGridInspection.closeInspection}
                      className="w-full"
                    />
                  </div>
                )}
            </div>
          )}
        </div>
        );
      })()}

      {/* Clean scientific status summary */}
      <footer
        data-testid="insar-inversion-status-bar"
        className="h-7 shrink-0 border-t border-sp-line bg-sp-canvas px-3 flex items-center justify-between gap-3 text-xs text-sp-text-secondary"
      >
        <div className="flex items-center gap-3 min-w-0 truncate">
          {workflowFamily === "dinsar" ? (
            activeDinsarPair ? (
              <>
                <span className="truncate font-mono text-sp-text-secondary tabular-nums">
                  {activeDinsarPair.reference_date && activeDinsarPair.secondary_date
                    ? `${activeDinsarPair.reference_date} → ${activeDinsarPair.secondary_date}`
                    : activeDinsarPair.pair_id}
                </span>
                {activeDinsarPair.pass_direction && (
                  <span>{activeDinsarPair.pass_direction}</span>
                )}
                {typeof activeDinsarPair.baseline_m === "number" && (
                  <span className="font-mono tabular-nums">
                    {activeDinsarPair.baseline_m.toFixed(1)} m
                  </span>
                )}
                {typeof activeDinsarPair.stats?.median_coherence === "number" && (
                  <span className="font-mono tabular-nums">
                    γ {activeDinsarPair.stats.median_coherence.toFixed(3)}
                  </span>
                )}
              </>
            ) : (
              <span className="truncate text-sp-text-secondary">
                {t("panels.hyp3.statusBarDinsarIdle")}
              </span>
            )
          ) : (
            <>
              {(effectiveStack?.name || linkedWorkspaceName) && (
                <span className="truncate text-sp-text-secondary">
                  {effectiveStack ? effectiveStack.name : linkedWorkspaceName}
                </span>
              )}
              {(overviewData?.crs_epsg ?? effectiveStack?.crs_epsg) && (
                <span>EPSG:{overviewData?.crs_epsg ?? effectiveStack?.crs_epsg}</span>
              )}
              {overviewData?.shape && overviewData.shape.length >= 2 && (
                <span>
                  {overviewData.shape[1]}×{overviewData.shape[0]}
                </span>
              )}
              {overviewData?.dates && overviewData.dates.length > 0 && (
                <span>
                  {t("panels.hyp3.inversionEpochsBadge", {
                    count: String(overviewData.dates.length),
                  })}
                </span>
              )}
              {overviewData?.reference_date && (
                <span>
                  {t("panels.hyp3.inversionReferenceBadge", {
                    date: overviewData.reference_date,
                  })}
                </span>
              )}
              {pipelineStatus?.timeseries_base_sha256 && (
                <span title={`timeseries_base.h5 SHA-256: ${pipelineStatus.timeseries_base_sha256}`}>
                  base {pipelineStatus.timeseries_base_sha256.slice(0, 8)}
                </span>
              )}
            </>
          )}
        </div>
        {diagnosticCount > 0 ? (
          <details data-testid="insar-inversion-diagnostics-details" className="shrink-0 relative">
            <summary className="cursor-pointer font-semibold text-sp-danger-text select-none">
              {t("panels.hyp3.statusBarDiagCount", { count: String(diagnosticCount) })}
            </summary>
            <div className="absolute right-0 bottom-6 z-20 w-56 rounded-sp-sm border border-sp-line bg-sp-surface p-2 space-y-1 text-xs text-sp-text-secondary">
              <div>{t("panels.hyp3.inversionLogsTitle")}</div>
            </div>
          </details>
        ) : (
          <span className="shrink-0 text-sp-text-muted">{t("panels.hyp3.statusSummaryReady")}</span>
        )}
      </footer>
    </div>
  );
}
