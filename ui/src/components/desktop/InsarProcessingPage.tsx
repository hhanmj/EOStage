import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  Bot,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cloud,
  Coins,
  FlaskConical,
  FolderOpen,
  Info,
  Layers,
  PanelLeftClose,
  PanelLeftOpen,
  PanelRightClose,
  PanelRightOpen,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { resolveInsarMapSourceKindOverride } from "@/lib/insarMapSourceKind";
import { cn } from "@/lib/utils";
import { DEFAULT_VELOCITY_COLORMAP } from "@/lib/insarMintpyPlot";
import {
  inspectExternalGis,
  isTauriDesktopHost,
  type ExternalGisInspectReport,
  type SceneRow,
} from "@/lib/bridge";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon } from "@/components/ui/EmptyStateVisuals";
import { SpSelect } from "@/components/ui/SpSelect";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import {
  buildMultiBurstPairs,
  buildSbasThresholdPairs,
  buildSequentialPairs,
  buildSingleReferencePairs,
  estimateBatchCredits,
  extractHyp3CandidateFromScene,
  extractHyp3ErrorMessage,
  extractInsarErrorCode,
  getHyp3DefaultCosts,
  hyp3GetState,
  hyp3RefreshAccountAndCosts,
  hyp3ResolveBaselines,
  hyp3SavePrefs,
  hyp3SubmitJobs,
  hyp3ValidateJobs,
  summarizeHyp3CandidatesAndGroups,
  type Hyp3AccountAndCosts,
  type Hyp3BaselineStackResult,
  type Hyp3Candidate,
  type Hyp3CandidatePair,
  type Hyp3Deployment,
  type Hyp3EarthdataReadiness,
  type Hyp3MultiBurstPair,
  type Hyp3NewJobRequest,
  type Hyp3Prefs,
  type Hyp3TrackedJob,
} from "@/shell/api/hyp3";
import {
  BASELINE_PLOT_PALETTE,
  buildInsarBaselineNetwork,
  buildMultiBurstDateNetworkInputs,
  buildTrackDateNetworkInputs,
  extractPerpendicularBaselineM,
  groupCandidatesIntoTrackStacks,
  groupMintpyReadyBatches,
  parseCoherenceTableText,
  serializeCoherenceTableText,
} from "@/lib/insarBaselinePlot";
import {
  hasIfgManifestTestAdapterForTests,
  ifgManifestList,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import { InsarBaselineNetworkChart } from "./InsarBaselineNetworkChart";
import {
  InsarInversionTab,
  type InsarInversionRuntimeSummary,
  type InsarInversionWorkbenchController,
  type InsarPipelineSettledEvent,
} from "./InsarInversionTab";
import {
  hasInsarProjectTestAdapterForTests,
  recordInsarProjectRun,
  updateInsarProjectRecipe,
  type InsarProjectInspection,
} from "@/shell/api/insarProject";
import { Hyp3JobsPanel } from "./Hyp3JobsPanel";
import {
  InsarWorkflowStepper,
  type InsarModuleKey,
} from "./InsarWorkflowStepper";
import { InsarStandardWorkbenchView } from "./InsarStandardWorkbenchView";
import type {
  InsarWorkbenchViewMode,
  InsarWorkflowFamily,
} from "./InsarWorkbenchTopbar";
import {
  buildHyp3DinsarOverlayLayer,
  insarDinsarPrepareHyp3Pair,
  type Hyp3DinsarPairResult,
} from "@/shell/api/insarDinsar";
import { InsarMapPreview } from "./InsarMapPreview";
import {
  InsarAssistantDrawer,
  type InsarAssistantBridgeSlice,
  type InsarAssistantPromptRequest,
} from "./InsarAssistantDrawer";
import {
  buildInsarScenarioPrompt,
  type InsarAssistantScenario,
} from "./InsarAssistantTrigger";
import type {
  InsarCurrentParamsSnapshot,
  InsarParamPatch,
} from "@/lib/insarParamSuggestions";
import type { InsarMapOverlayLayer } from "@/lib/insarMapOverlay";
import {
  buildInsarLiveContextSnapshot,
  INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS,
  sanitizeInsarLiveContextText,
  type InsarRecentErrorInput,
} from "@/lib/insarLiveContext";
import { useHyp3BackgroundMonitor } from "@/lib/useHyp3BackgroundMonitor";
import { countCompletedInsarSteps } from "@/lib/insarPipelineFormatting";
import { INSAR_PIPELINE_DISPLAY_STAGE_COUNT } from "@/lib/insarPipelineStages";

export type InsarTabKey = "compose" | "inversion";

export const INSAR_BETA_BANNER_DISMISSED_KEY =
  "eostage.insar.betaBannerDismissed.v020";

function readBetaBannerDismissed(): boolean {
  try {
    return window.localStorage.getItem(INSAR_BETA_BANNER_DISMISSED_KEY) === "1";
  } catch {
    return false;
  }
}

function persistBetaBannerDismissed(): void {
  try {
    window.localStorage.setItem(INSAR_BETA_BANNER_DISMISSED_KEY, "1");
  } catch {
    // Ignore storage quota or restricted-context failures.
  }
}

function resolveModuleFromFocus(
  req: InsarProcessingPageProps["focusTabRequest"]
): InsarModuleKey {
  if (req?.tab === "inversion") return "03";
  if (req?.composeView === "jobs") return "02";
  return "01";
}

import type { CfGridInspectionController } from "@/lib/useCfGridInspection";
export interface InsarProcessingPageProps {
  scenes: readonly SceneRow[];
  /** Whether the InSAR route is currently visible (false while hidden behind #/settings). */
  active?: boolean;
  allMatchingSelected?: boolean;
  defaultJobName?: string | null;
  workbenchCheckedCount?: number;
  focusTabRequest?: {
    tab: InsarTabKey;
    composeView?: "plan" | "jobs";
    batchName?: string | null;
    nonce: number;
  } | null;
  onGoToWorkbench?: (suggestedSource?: "burst" | "slc") => void;
  onGoToAgent?: () => void;
  onSyncWorkbenchChecked?: () => void;
  onRemoveStagedScene?: (sceneId: string) => void;
  onClearStagedScenes?: () => void;
  onOpenAccountSettings: () => void;
  onOpenRuntimeSettings?: () => void;
  onOpenModelSettings?: () => void;
  onOpenFullAgent?: (sessionId?: string | null) => void;
  onOpenGacosRequest?: () => void;
  onPushToMap?: (layer: InsarMapOverlayLayer) => void;
  onPreviewExportOnMap?: (filePath: string) => void | Promise<void>;
  /** Shared CF-1.8 cube inspection controller owned by DesktopWorkbench. */
  cfGridInspection?: CfGridInspectionController;
  /** Switches back to the live Map Workbench (used when picking transect endpoints). */
  onNavigateToMap?: () => void;
  /** Reports active InSAR project/pipeline workspace roots upward for CF-1.8 auth/scope sync. */
  onInsarWorkspaceRootsChange?: (roots: readonly string[], activeInsarWorkspaceDir: string | null) => void;
  /** Preloaded persisted project roots so Module 05 discovers cubes on cold project-only boot. */
  preloadedWorkspaceRoots?: readonly string[];
  onSubmitted?: () => void;
  onDownloadCompleted?: () => void;
  inspectExternalGisOverride?: () => Promise<ExternalGisInspectReport | null>;
  assistantBridgeOverride?: InsarAssistantBridgeSlice | null;
  /** Initial view mode: desktop launches in "workbench"; defaults to "classic_steps" for compatibility. */
  initialViewMode?: InsarWorkbenchViewMode;
}

type JobTypeOption =
  | "RTC_GAMMA"
  | "INSAR_GAMMA"
  | "INSAR_ISCE_BURST"
  | "INSAR_ISCE_MULTI_BURST";

type PairingMode = "sequential_1" | "sequential_2" | "sbas" | "single_ref" | "manual";

function suggestJobName(seed?: string | null): string {
  const today = new Date().toISOString().slice(0, 10).replace(/-/g, "");
  const cleanSeed = (seed || "")
    .trim()
    .replace(/[^a-zA-Z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 40);
  return cleanSeed ? `s1-${cleanSeed}-${today}` : `s1-hyp3-${today}`;
}

export { resolveInsarMapSourceKindOverride };

export function InsarProcessingPage({
  scenes,
  active = true,
  allMatchingSelected = false,
  defaultJobName,
  workbenchCheckedCount = 0,
  focusTabRequest = null,
  onGoToWorkbench,
  onGoToAgent,
  onSyncWorkbenchChecked,
  onRemoveStagedScene,
  onClearStagedScenes,
  onOpenAccountSettings,
  onOpenRuntimeSettings,
  onOpenModelSettings,
  onOpenFullAgent,
  onOpenGacosRequest,
  onPushToMap,
  onPreviewExportOnMap,
  cfGridInspection,
  onNavigateToMap,
  onInsarWorkspaceRootsChange,
  preloadedWorkspaceRoots,
  onSubmitted,
  onDownloadCompleted,
  inspectExternalGisOverride,
  assistantBridgeOverride,
  initialViewMode = "classic_steps",
}: InsarProcessingPageProps) {
  const { t } = useI18n();
  const [viewMode, setViewMode] = useState<InsarWorkbenchViewMode>(() =>
    focusTabRequest?.tab ? "classic_steps" : initialViewMode
  );
  const [workflowFamily, setWorkflowFamily] = useState<InsarWorkflowFamily>("sbas");
  const [activeDinsarPair, setActiveDinsarPair] = useState<Hyp3DinsarPairResult | null>(null);
  const [openingDinsarJobId, setOpeningDinsarJobId] = useState<string | null>(null);
  const [openingLocalHyp3Pair, setOpeningLocalHyp3Pair] = useState<boolean>(false);
  const lastTwoSceneAutoPresetSigRef = useRef<string | null>(null);
  const [activeModule, setActiveModule] = useState<InsarModuleKey>(() =>
    resolveModuleFromFocus(focusTabRequest)
  );
  const lastHandledFocusNonceRef = useRef<number | null>(
    focusTabRequest?.tab ? focusTabRequest.nonce : null
  );
  const [assistantOpen, setAssistantOpen] = useState(false);
  const [step03RightPaneOpen, setStep03RightPaneOpen] = useState(true);
  const [step04LeftPaneOpen, setStep04LeftPaneOpen] = useState(true);
  const autoCollapsedPanesRef = useRef<{
    compose: boolean;
    step03: boolean;
    step04: boolean;
  }>({ compose: false, step03: false, step04: false });
  const [pendingAssistantPrompt, setPendingAssistantPrompt] =
    useState<InsarAssistantPromptRequest | null>(null);
  const assistantPromptNonceRef = useRef<number>(0);
  const [step04Params, setStep04Params] = useState<
    Pick<
      InsarCurrentParamsSnapshot,
      "coherenceThreshold" | "tropoMethod" | "unwrapErrorMethod" | "referenceLalo"
    >
  >({ coherenceThreshold: "0.45", tropoMethod: "no", unwrapErrorMethod: "no", referenceLalo: "" });
  const [step04ParamPatch, setStep04ParamPatch] = useState<{
    nonce: number;
    patch: InsarParamPatch;
  } | null>(null);
  const step04PatchNonceRef = useRef<number>(0);
  const activeTab: InsarTabKey =
    activeModule === "01" || activeModule === "02" ? "compose" : "inversion";
  const composeView: "plan" | "jobs" = activeModule === "02" ? "jobs" : "plan";
  const [entryMintpyProbing, setEntryMintpyProbing] = useState<boolean>(false);
  const [entryMintpyReady, setEntryMintpyReady] = useState<boolean>(false);
  const [entryMintpyLabel, setEntryMintpyLabel] = useState<string>("");
  const [entryStackCount, setEntryStackCount] = useState<number | null>(null);
  const [entryStacks, setEntryStacks] = useState<IfgStackSummary[]>([]);
  const [inversionRuntime, setInversionRuntime] =
    useState<InsarInversionRuntimeSummary | null>(null);
  const [projectRefreshNonce, setProjectRefreshNonce] = useState<number>(0);
  const workbenchControllerRef = useRef<InsarInversionWorkbenchController | null>(null);
  const velocityDisplayDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingVelocityDisplayPatchRef = useRef<
    Parameters<InsarInversionWorkbenchController["updateVelocityDisplay"]>[0]
  >({});
  const [pendingVelocityDisplayPatch, setPendingVelocityDisplayPatch] = useState<
    Parameters<InsarInversionWorkbenchController["updateVelocityDisplay"]>[0]
  >({});
  const clearPendingVelocityDisplay = useCallback(() => {
    if (velocityDisplayDebounceRef.current !== null) {
      clearTimeout(velocityDisplayDebounceRef.current);
      velocityDisplayDebounceRef.current = null;
    }
    pendingVelocityDisplayPatchRef.current = {};
    setPendingVelocityDisplayPatch({});
  }, []);
  useEffect(() => {
    return () => {
      clearPendingVelocityDisplay();
    };
  }, [clearPendingVelocityDisplay]);
  const activeProjectRef = useRef<InsarProjectInspection | null>(null);
  const [activeProjectId, setActiveProjectId] = useState<string | null>(null);
  const [activeProjectRootDir, setActiveProjectRootDir] = useState<string | null>(null);
  const registeredWorkspaceRoots = useMemo(() => {
    const out: string[] = [];
    const seen = new Set<string>();
    const push = (raw?: string | null) => {
      const trimmed = raw?.trim();
      if (!trimmed || seen.has(trimmed)) return;
      seen.add(trimmed);
      out.push(trimmed);
    };
    push(activeProjectRootDir);
    if (preloadedWorkspaceRoots) {
      for (const r of preloadedWorkspaceRoots) push(r);
    }
    return out;
  }, [activeProjectRootDir, preloadedWorkspaceRoots]);

  const refreshEntryStackCount = useCallback(async () => {
    if (!(isTauriDesktopHost() || hasIfgManifestTestAdapterForTests())) return;
    try {
      const res = await ifgManifestList();
      setEntryStackCount(res.stacks.length);
      setEntryStacks(res.stacks);
    } catch {
      // Non-fatal; the manifest panel surfaces its own errors.
    }
  }, []);

  const handlePipelineSettled = useCallback(
    (evt: InsarPipelineSettledEvent) => {
      const ctx = evt.projectContext;
      const fallbackProj = activeProjectRef.current;
      const projectId = ctx?.projectId ?? fallbackProj?.manifest.project_id ?? null;
      const recipeId = ctx?.recipeId ?? fallbackProj?.manifest.active_recipe_id ?? null;
      const l2Engine = ctx?.l2Engine ?? fallbackProj?.manifest.active_l2_engine ?? null;
      if (!projectId || !recipeId || !l2Engine) return;
      if (!(isTauriDesktopHost() || hasInsarProjectTestAdapterForTests())) return;
      void recordInsarProjectRun({
        project_id: projectId,
        run: {
          run_id: evt.runId,
          recipe_id: recipeId,
          l2_engine: l2Engine,
          created_at: new Date().toISOString(),
          finished_at: new Date().toISOString(),
          final_state: evt.finalState,
          workspace_dir: evt.workspaceDir,
          mintpy_dir: evt.mintpyDir,
          snapshot_dir: null,
          param_overrides_snapshot: evt.paramsSnapshot,
          metrics: {
            pair_count: evt.pairCount,
            epoch_count: evt.epochCount,
            min_mm_yr: evt.minMmYr,
            max_mm_yr: evt.maxMmYr,
            mean_mm_yr: evt.meanMmYr,
            p98_abs_mm_yr: evt.p98AbsMmYr,
            valid_sampled_pixels: evt.validSampledPixels,
            duration_ms_total: evt.durationMsTotal,
            colormap: evt.colormap ?? null,
          },
          mode_quality_status: evt.modeQualityStatus,
          mode_quality_verdict_id: evt.modeQualityVerdictId,
          preview_png_path: evt.previewPngPath,
          preview_png_data_url: evt.previewPngDataUrl ?? null,
          map_overlay_png_path: evt.mapOverlayPngPath,
          map_overlay_bounds_latlon: evt.mapOverlayBoundsLatLon,
          timeseries_base_sha256: evt.timeseriesBaseSha256,
        },
      })
        .then(() => {
          setProjectRefreshNonce((n) => n + 1);
        })
        .catch(() => {
          // Best-effort run recording must never disrupt pipeline completion.
        });
    },
    [],
  );

  const handleStackOrWorkspaceBound = useCallback(
    (binding: { stackId?: string | null; workspaceDir?: string | null }) => {
      void refreshEntryStackCount();
      const proj = activeProjectRef.current;
      if (!proj) {
        setProjectRefreshNonce((n) => n + 1);
        return;
      }
      if (!(isTauriDesktopHost() || hasInsarProjectTestAdapterForTests())) {
        setProjectRefreshNonce((n) => n + 1);
        return;
      }
      const req: {
        project_id: string;
        linked_manifest_id?: string | null;
        linked_mintpy_workspace_dir?: string | null;
      } = { project_id: proj.manifest.project_id };
      let changed = false;
      if (binding.stackId && binding.stackId !== proj.manifest.linked_manifest_id) {
        req.linked_manifest_id = binding.stackId;
        changed = true;
      }
      if (
        binding.workspaceDir &&
        binding.workspaceDir !== proj.manifest.linked_mintpy_workspace_dir
      ) {
        req.linked_mintpy_workspace_dir = binding.workspaceDir;
        changed = true;
      }
      if (!changed) {
        setProjectRefreshNonce((n) => n + 1);
        return;
      }
      void updateInsarProjectRecipe(req)
        .then(() => {
          setProjectRefreshNonce((n) => n + 1);
        })
        .catch(() => {
          // Non-fatal auto-link attempt.
        });
    },
    [refreshEntryStackCount],
  );

  const handleManifestChanged = useCallback(() => {
    void refreshEntryStackCount();
    setProjectRefreshNonce((n) => n + 1);
  }, [refreshEntryStackCount]);

  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    setEntryMintpyProbing(true);
    const probePromise = inspectExternalGisOverride
      ? inspectExternalGisOverride()
      : inspectExternalGis(false);
    probePromise
      .then((report) => {
        if (cancelled) return;
        const envs = report?.conda_environments ?? [];
        const mintpyEnv = envs.find((e) =>
          (e.geo_packages ?? []).some((p) => p.toLowerCase() === "mintpy")
        );
        setEntryMintpyReady(Boolean(mintpyEnv));
        setEntryMintpyLabel(mintpyEnv?.name ?? "");
      })
      .catch(() => {
        if (!cancelled) {
          setEntryMintpyReady(false);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setEntryMintpyProbing(false);
        }
      });

    void refreshEntryStackCount();
    return () => {
      cancelled = true;
    };
  }, [active, inspectExternalGisOverride, refreshEntryStackCount]);

  useEffect(() => {
    if (!focusTabRequest?.tab) return;
    if (lastHandledFocusNonceRef.current === focusTabRequest.nonce) return;
    lastHandledFocusNonceRef.current = focusTabRequest.nonce;
    setViewMode("classic_steps");
    setActiveModule(resolveModuleFromFocus(focusTabRequest));
    if (focusTabRequest.batchName) {
      setSelectedInversionBatch(focusTabRequest.batchName);
    }
  }, [
    focusTabRequest?.nonce,
    focusTabRequest?.tab,
    focusTabRequest?.composeView,
    focusTabRequest?.batchName,
  ]);

  // Extract HyP3-eligible Sentinel-1 candidates and optional Bperp metadata
  const extracted = useMemo(() => {
    const valid: Hyp3Candidate[] = [];
    const sceneByGranule = new Map<string, SceneRow>();
    const perpBaselines: Record<string, number | null> = {};
    let skipped = 0;
    const seen = new Set<string>();
    for (const s of scenes) {
      const c = extractHyp3CandidateFromScene(s);
      if (!c) {
        skipped += 1;
        continue;
      }
      if (!seen.has(c.granuleId)) {
        seen.add(c.granuleId);
        valid.push(c);
        sceneByGranule.set(c.granuleId, s);
        perpBaselines[c.granuleId] = extractPerpendicularBaselineM(s);
      }
    }
    return { valid, skipped, sceneByGranule, perpBaselines };
  }, [scenes]);

  const burstCandidates = useMemo(
    () => extracted.valid.filter((c) => c.kind === "burst"),
    [extracted.valid]
  );
  const slcCandidates = useMemo(
    () => extracted.valid.filter((c) => c.kind === "slc"),
    [extracted.valid]
  );
  const grdOrSlcCandidates = useMemo(
    () => extracted.valid.filter((c) => c.kind === "slc" || c.kind === "grd"),
    [extracted.valid]
  );

  const defaultJobType: JobTypeOption = useMemo(() => {
    if (burstCandidates.length >= 2) return "INSAR_ISCE_BURST";
    if (slcCandidates.length >= 2) return "INSAR_GAMMA";
    if (grdOrSlcCandidates.length >= 1) return "RTC_GAMMA";
    return "INSAR_ISCE_BURST";
  }, [burstCandidates.length, slcCandidates.length, grdOrSlcCandidates.length]);

  const [jobType, setJobType] = useState<JobTypeOption>(defaultJobType);
  useEffect(() => {
    if (scenes.length > 0) {
      setJobType(defaultJobType);
    }
  }, [defaultJobType, scenes.length]);

  const [readiness, setReadiness] = useState<Hyp3EarthdataReadiness>("missing");
  const [hyp3StateInitialized, setHyp3StateInitialized] = useState(false);
  const [workbenchJobsPolling, setWorkbenchJobsPolling] = useState(false);
  const [classicJobsPolling, setClassicJobsPolling] = useState(false);
  const [isWorkbenchJobsNodeSelected, setIsWorkbenchJobsNodeSelected] = useState(false);
  const [prefs, setPrefs] = useState<Hyp3Prefs>({
    deployment: "basic",
    default_output_dir: null,
  });
  const [deployment, setDeployment] = useState<Hyp3Deployment>("basic");
  const [localJobs, setLocalJobs] = useState<Hyp3TrackedJob[]>([]);
  const [selectedInversionBatch, setSelectedInversionBatch] = useState<string | null>(() =>
    focusTabRequest?.tab ? focusTabRequest.batchName ?? null : null
  );
  const [accountCosts, setAccountCosts] = useState<Hyp3AccountAndCosts | null>(null);
  const [loadingAccount, setLoadingAccount] = useState(false);
  const [accountError, setAccountError] = useState<string | null>(null);

  const [jobName, setJobName] = useState<string>(() => suggestJobName(defaultJobName));
  useEffect(() => {
    if (defaultJobName) {
      setJobName((prev) => (prev.trim() ? prev : suggestJobName(defaultJobName)));
    }
  }, [defaultJobName]);

  const [pairingMode, setPairingMode] = useState<PairingMode>("sequential_1");
  const [maxTemporalDaysText, setMaxTemporalDaysText] = useState<string>("200");
  const [maxPerpBaselineText, setMaxPerpBaselineText] = useState<string>("200");
  const [selectedStackKey, setSelectedStackKey] = useState<string | null>(null);
  const [baselineViewMode, setBaselineViewMode] = useState<"single" | "dual">("single");
  const [coherenceByStack, setCoherenceByStack] = useState<
    Record<string, Record<string, number>>
  >({});
  const [coherenceThresholdText, setCoherenceThresholdText] = useState<string>("0.40");
  const [referenceDateByStack, setReferenceDateByStack] = useState<Record<string, string>>({});
  const [resolvedBaselinesByStack, setResolvedBaselinesByStack] = useState<
    Record<string, { signature: string; result: Hyp3BaselineStackResult }>
  >({});
  const [baselinesLoading, setBaselinesLoading] = useState(false);
  const [baselinesError, setBaselinesError] = useState<string | null>(null);
  const [baselineRetryNonce, setBaselineRetryNonce] = useState(0);
  const [scenesExpanded, setScenesExpanded] = useState(false);
  const [referenceGranuleId, setReferenceGranuleId] = useState<string>("");
  const [manualPairs, setManualPairs] = useState<Hyp3CandidatePair[]>([]);
  const [excludedPairIds, setExcludedPairIds] = useState<Set<string>>(() => new Set());
  const [manualRefId, setManualRefId] = useState<string>("");
  const [manualSecId, setManualSecId] = useState<string>("");
  const [firstPairOnlyAncillary, setFirstPairOnlyAncillary] = useState<boolean>(true);

  // RTC_GAMMA parameters
  const [rtcResolution, setRtcResolution] = useState<30 | 20 | 10>(30);
  const [rtcRadiometry, setRtcRadiometry] = useState<"gamma0" | "sigma0">("gamma0");
  const [rtcScale, setRtcScale] = useState<"power" | "decibel" | "amplitude">("power");
  const [rtcSpeckleFilter, setRtcSpeckleFilter] = useState<boolean>(false);
  const [rtcDemMatching, setRtcDemMatching] = useState<boolean>(false);
  const [rtcIncludeDem, setRtcIncludeDem] = useState<boolean>(false);
  const [rtcIncludeIncMap, setRtcIncludeIncMap] = useState<boolean>(false);
  const [rtcIncludeScattering, setRtcIncludeScattering] = useState<boolean>(false);
  const [rtcIncludeRgb, setRtcIncludeRgb] = useState<boolean>(false);

  // INSAR_GAMMA parameters
  const [insarLooks, setInsarLooks] = useState<"20x4" | "10x2">("20x4");
  const [insarPhaseFilter, setInsarPhaseFilter] = useState<string>("0.6");
  const [insarIncludeDem, setInsarIncludeDem] = useState<boolean>(true);
  const [insarIncludeIncMap, setInsarIncludeIncMap] = useState<boolean>(true);
  const [insarIncludeLookVectors, setInsarIncludeLookVectors] = useState<boolean>(false);
  const [insarIncludeDisplacement, setInsarIncludeDisplacement] = useState<boolean>(false);
  const [insarIncludeWrappedPhase, setInsarIncludeWrappedPhase] = useState<boolean>(false);
  const [insarWaterMask, setInsarWaterMask] = useState<boolean>(false);
  const [composeRightPaneOpen, setComposeRightPaneOpen] = useState<boolean>(true);
  const [step01VisualMode, setStep01VisualMode] = useState<"network" | "map">("network");
  const [betaBannerDismissed, setBetaBannerDismissed] = useState<boolean>(
    readBetaBannerDismissed
  );

  // INSAR_ISCE_BURST & INSAR_ISCE_MULTI_BURST parameters
  const [burstLooks, setBurstLooks] = useState<"20x4" | "10x2" | "5x1">("20x4");
  const [burstWaterMask, setBurstWaterMask] = useState<boolean>(false);

  const [validating, setValidating] = useState(false);
  const [validateBanner, setValidateBanner] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState<string | null>(null);
  // Real machine `error.code` captured alongside each user-visible message so
  // the passive snapshot keeps the true diagnostic identity instead of a
  // generic label like "submit"/"baseline"/"account" (WS2 review).
  const insarErrorCodeRef = useRef<Record<"submit" | "baseline" | "account", string | null>>({
    submit: null,
    baseline: null,
    account: null,
  });
  const accountLoadGenerationRef = useRef(0);
  const accountLoadInFlightRef = useRef<{
    deployment: Hyp3Deployment;
    generation: number;
  } | null>(null);
  const accountCostsDeploymentRef = useRef<Hyp3Deployment | null>(null);

  const loadAccount = useCallback(async (dep: Hyp3Deployment) => {
    // Only the same deployment can share an in-flight request; switching
    // deployments supersedes it so the new account is always fetched.
    if (accountLoadInFlightRef.current?.deployment === dep) return;
    const generation = ++accountLoadGenerationRef.current;
    accountLoadInFlightRef.current = { deployment: dep, generation };
    if (accountCostsDeploymentRef.current !== dep) setAccountCosts(null);
    setLoadingAccount(true);
    setAccountError(null);
    insarErrorCodeRef.current.account = null;
    try {
      const res = await hyp3RefreshAccountAndCosts(dep);
      if (accountLoadGenerationRef.current !== generation) return;
      accountCostsDeploymentRef.current = dep;
      setAccountCosts(res);
    } catch (err) {
      if (accountLoadGenerationRef.current !== generation) return;
      insarErrorCodeRef.current.account = extractInsarErrorCode(err);
      setAccountError(extractHyp3ErrorMessage(err));
    } finally {
      if (accountLoadGenerationRef.current === generation) {
        accountLoadInFlightRef.current = null;
        setLoadingAccount(false);
      }
    }
  }, []);

  const refreshLocalState = useCallback(async () => {
    try {
      const snap = await hyp3GetState();
      setReadiness(snap.earthdata_readiness);
      setPrefs(snap.prefs);
      setDeployment(snap.prefs.deployment);
      setLocalJobs(snap.jobs);
      return snap;
    } catch {
      return null;
    }
  }, []);

  // Stable callback so Hyp3JobsPanel's local-load effect is not re-created on
  // every page render (which could otherwise re-issue getState repeatedly).
  const handlePanelDownloadCompleted = useCallback(() => {
    void refreshLocalState();
    void refreshEntryStackCount();
    onDownloadCompleted?.();
  }, [refreshLocalState, refreshEntryStackCount, onDownloadCompleted]);

  useEffect(() => {
    let cancelled = false;
    hyp3GetState()
      .then((snap) => {
        if (cancelled) return;
        setReadiness(snap.earthdata_readiness);
        setPrefs(snap.prefs);
        setDeployment(snap.prefs.deployment);
        setLocalJobs(snap.jobs);
        setHyp3StateInitialized(true);
      })
      .catch(() => {
        if (!cancelled) {
          setHyp3StateInitialized(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [loadAccount]);

  const handleBackgroundJobTransitions = useCallback(
    (summary: { succeededCount: number; failedCount: number }) => {
      if (summary.succeededCount > 0) {
        emitTopToast({
          tone: "success",
          text: t("panels.hyp3.bgJobsCompletedToast", {
            count: String(summary.succeededCount),
          }),
        });
      }
      if (summary.failedCount > 0) {
        emitTopToast({
          tone: "danger",
          text: t("panels.hyp3.bgJobsFailedToast", {
            count: String(summary.failedCount),
          }),
        });
      }
    },
    [t],
  );

  const isViewingJobsPanel =
    active &&
    ((viewMode === "classic_steps" && activeModule === "02") ||
      (viewMode === "workbench" && isWorkbenchJobsNodeSelected));

  const bgHyp3Status = useHyp3BackgroundMonitor({
    jobs: localJobs,
    initialized: hyp3StateInitialized,
    deployment,
    readiness,
    paused: workbenchJobsPolling || classicJobsPolling,
    viewingJobsPanel: isViewingJobsPanel,
    onJobsSynced: setLocalJobs,
    onAccountSynced: (acc) => {
      if (acc) setAccountCosts(acc);
    },
    onJobTransitions: handleBackgroundJobTransitions,
  });

  const handleOpenJobsFromStatusPill = useCallback(() => {
    bgHyp3Status.clearUnread();
    setActiveModule("02");
    setViewMode("classic_steps");
  }, [bgHyp3Status.clearUnread]);

  useEffect(() => {
    if (isViewingJobsPanel) {
      bgHyp3Status.clearUnread();
    }
  }, [isViewingJobsPanel, bgHyp3Status.clearUnread]);

  const backgroundJobStatus = useMemo(
    () => ({
      activeCount: bgHyp3Status.activeCount,
      unreadSucceeded: bgHyp3Status.unreadSucceeded,
      unreadFailed: bgHyp3Status.unreadFailed,
      authPaused: bgHyp3Status.authPaused,
      onOpenJobs: handleOpenJobsFromStatusPill,
    }),
    [
      bgHyp3Status.activeCount,
      bgHyp3Status.unreadSucceeded,
      bgHyp3Status.unreadFailed,
      bgHyp3Status.authPaused,
      handleOpenJobsFromStatusPill,
    ],
  );

  // One effect owns automatic account refresh; loadAccount coalesces only
  // same-deployment overlap and latest-request-wins prevents stale responses.
  useEffect(() => {
    if (
      activeTab === "compose" &&
      readiness === "ready" &&
      (!accountCosts || accountCostsDeploymentRef.current !== deployment)
    ) {
      void loadAccount(deployment);
    }
  }, [activeTab, readiness, accountCosts, deployment, loadAccount]);

  useEffect(() => {
    if (activeTab === "inversion") {
      void refreshLocalState();
    }
  }, [activeTab, focusTabRequest?.nonce, refreshLocalState]);

  const readyBatchCount = useMemo(
    () => groupMintpyReadyBatches(localJobs).length,
    [localJobs]
  );

  const activeCloudJobCount = useMemo(
    () =>
      localJobs.filter(
        (item) =>
          item.deployment === prefs.deployment &&
          (item.job.status_code === "PENDING" || item.job.status_code === "RUNNING")
      ).length,
    [localJobs, prefs.deployment]
  );

  const succeededJobCount = useMemo(
    () =>
      localJobs.filter(
        (item) =>
          item.deployment === prefs.deployment &&
          item.job.status_code === "SUCCEEDED"
      ).length,
    [localJobs, prefs.deployment]
  );

  const handleDeploymentChange = async (next: Hyp3Deployment) => {
    setDeployment(next);
    setValidateBanner(null);
    setSubmitError(null);
    insarErrorCodeRef.current.submit = null;
    const updatedPrefs: Hyp3Prefs = { ...prefs, deployment: next };
    setPrefs(updatedPrefs);
    try {
      await hyp3SavePrefs(updatedPrefs);
    } catch {
      // Non-fatal
    }
    if (readiness === "ready") {
      void loadAccount(next);
    }
  };

  const activeInsarCandidates = useMemo(() => {
    if (jobType === "INSAR_GAMMA") return slcCandidates;
    if (jobType === "INSAR_ISCE_BURST" || jobType === "INSAR_ISCE_MULTI_BURST") {
      return burstCandidates;
    }
    return [];
  }, [jobType, slcCandidates, burstCandidates]);

  useEffect(() => {
    setExcludedPairIds(new Set());
    if (activeInsarCandidates.length > 0) {
      const firstId = activeInsarCandidates[0].granuleId;
      const secondId =
        activeInsarCandidates[1]?.granuleId ?? activeInsarCandidates[0].granuleId;
      setReferenceGranuleId((prev) =>
        activeInsarCandidates.some((c) => c.granuleId === prev) ? prev : firstId
      );
      setManualRefId(firstId);
      setManualSecId(secondId);
    } else {
      setReferenceGranuleId("");
      setManualRefId("");
      setManualSecId("");
    }
  }, [activeInsarCandidates, jobType]);

  const maxTemporalDays = useMemo(() => {
    const parsed = Number(maxTemporalDaysText);
    if (!Number.isFinite(parsed) || parsed <= 0) return null;
    return Math.round(parsed);
  }, [maxTemporalDaysText]);

  const maxPerpBaselineM = useMemo(() => {
    const parsed = Number(maxPerpBaselineText);
    if (!Number.isFinite(parsed) || parsed <= 0) return null;
    return Math.round(parsed);
  }, [maxPerpBaselineText]);

  const trackStacks = useMemo(
    () => groupCandidatesIntoTrackStacks(activeInsarCandidates),
    [activeInsarCandidates]
  );

  const activeStack = useMemo(
    () => trackStacks.find((s) => s.stackKey === selectedStackKey) ?? trackStacks[0] ?? null,
    [trackStacks, selectedStackKey]
  );

  const activeStackReferenceDate = useMemo(() => {
    if (!activeStack) return undefined;
    const saved = referenceDateByStack[activeStack.stackKey];
    if (saved && activeStack.dates.includes(saved)) return saved;
    return activeStack.defaultReferenceDate || activeStack.dates[0];
  }, [activeStack, referenceDateByStack]);

  const secondaryStack = useMemo(() => {
    if (!activeStack || trackStacks.length < 2) return null;
    return trackStacks.find((s) => s.stackKey !== activeStack.stackKey) ?? null;
  }, [activeStack, trackStacks]);

  const secondaryStackReferenceDate = useMemo(() => {
    if (!secondaryStack) return undefined;
    const saved = referenceDateByStack[secondaryStack.stackKey];
    if (saved && secondaryStack.dates.includes(saved)) return saved;
    return secondaryStack.defaultReferenceDate || secondaryStack.dates[0];
  }, [secondaryStack, referenceDateByStack]);

  const coherenceThreshold = useMemo(() => {
    const parsed = Number(coherenceThresholdText);
    if (!Number.isFinite(parsed) || parsed <= 0 || parsed > 1) return null;
    return parsed;
  }, [coherenceThresholdText]);

  useEffect(() => {
    if (activeTab !== "compose" || jobType === "RTC_GAMMA" || !activeStack || activeStack.dates.length < 2) {
      setBaselinesLoading(false);
      setBaselinesError(null);
      insarErrorCodeRef.current.baseline = null;
      return;
    }
    const repIds = activeStack.dates
      .map((d) => activeStack.representativeGranuleByDate[d])
      .filter((id): id is string => Boolean(id));
    if (repIds.length < 2) return;
    const refDate = activeStackReferenceDate ?? activeStack.dates[0];
    const refGranuleId = activeStack.representativeGranuleByDate[refDate] ?? repIds[0];
    const signature = `${activeStack.stackKey}::${refGranuleId}::${repIds.join(",")}::${baselineRetryNonce}`;
    const cached = resolvedBaselinesByStack[activeStack.stackKey];
    if (cached?.signature === signature) {
      const hasInsufficientBaselines =
        cached.result.source === "unavailable" ||
        (cached.result.unresolved_ids.length > 0 &&
          Object.keys(cached.result.baselines).length < 2);
      setBaselinesLoading(false);
      insarErrorCodeRef.current.baseline = null;
      setBaselinesError(
        hasInsufficientBaselines
          ? `unresolved: ${cached.result.unresolved_ids.length}`
          : null
      );
      return;
    }

    let cancelled = false;
    setBaselinesLoading(true);
    setBaselinesError(null);
    insarErrorCodeRef.current.baseline = null;
    void hyp3ResolveBaselines(repIds, refGranuleId)
      .then((res) => {
        if (cancelled) return;
        insarErrorCodeRef.current.baseline = null;
        setResolvedBaselinesByStack((prev) => ({
          ...prev,
          [activeStack.stackKey]: { signature, result: res },
        }));
        const hasInsufficientBaselines =
          res.source === "unavailable" ||
          (res.unresolved_ids.length > 0 &&
            Object.keys(res.baselines).length < 2);
        if (hasInsufficientBaselines) {
          setBaselinesError(`unresolved: ${res.unresolved_ids.length}`);
        }
      })
      .catch((err) => {
        if (cancelled) return;
        insarErrorCodeRef.current.baseline = extractInsarErrorCode(err);
        setBaselinesError(extractHyp3ErrorMessage(err));
      })
      .finally(() => {
        if (!cancelled) setBaselinesLoading(false);
      });

    return () => {
      cancelled = true;
    };
  }, [
    activeStack,
    activeStackReferenceDate,
    activeTab,
    baselineRetryNonce,
    jobType,
    resolvedBaselinesByStack,
  ]);

  // Lazy secondary track CMR fetch ONLY when user switches to Dual-Orbit (a/b) comparison (PRIV-REG-001)
  useEffect(() => {
    if (
      baselineViewMode !== "dual" ||
      activeTab !== "compose" ||
      jobType === "RTC_GAMMA" ||
      !secondaryStack ||
      secondaryStack.dates.length < 2
    ) {
      return;
    }
    const repIds = secondaryStack.dates
      .map((d) => secondaryStack.representativeGranuleByDate[d])
      .filter((id): id is string => Boolean(id));
    if (repIds.length < 2) return;
    const refDate = secondaryStackReferenceDate ?? secondaryStack.dates[0];
    const refGranuleId = secondaryStack.representativeGranuleByDate[refDate] ?? repIds[0];
    const signature = `${secondaryStack.stackKey}::${refGranuleId}::${repIds.join(",")}::${baselineRetryNonce}`;
    if (resolvedBaselinesByStack[secondaryStack.stackKey]?.signature === signature) {
      return;
    }

    let cancelled = false;
    void hyp3ResolveBaselines(repIds, refGranuleId)
      .then((res) => {
        if (cancelled) return;
        setResolvedBaselinesByStack((prev) => ({
          ...prev,
          [secondaryStack.stackKey]: { signature, result: res },
        }));
      })
      .catch(() => {
        // Non-fatal fallback on secondary panel
      });
    return () => {
      cancelled = true;
    };
  }, [
    activeTab,
    baselineRetryNonce,
    baselineViewMode,
    jobType,
    resolvedBaselinesByStack,
    secondaryStack,
    secondaryStackReferenceDate,
  ]);

  const bperpByGranule = useMemo(() => {
    const merged: Record<string, number | null> = { ...extracted.perpBaselines };
    for (const stack of trackStacks) {
      const resolved = resolvedBaselinesByStack[stack.stackKey]?.result;
      if (!resolved) continue;
      for (const dateKey of stack.dates) {
        const repId = stack.representativeGranuleByDate[dateKey];
        const entry =
          (repId ? resolved.baselines[repId] : undefined) ??
          stack.granulesByDate[dateKey]
            ?.map((gid) => resolved.baselines[gid])
            .find((e) => e !== undefined);
        if (!entry || !Number.isFinite(entry.bperp_m)) continue;
        const allForDate = stack.granulesByDate[dateKey] ?? [entry.granule_id];
        for (const gid of allForDate) {
          merged[gid] = entry.bperp_m;
        }
        merged[entry.granule_id] = entry.bperp_m;
      }
      for (const [gid, entry] of Object.entries(resolved.baselines)) {
        if (Number.isFinite(entry.bperp_m)) {
          merged[gid] = entry.bperp_m;
        }
      }
    }
    return merged;
  }, [extracted.perpBaselines, resolvedBaselinesByStack, trackStacks]);

  const groupReport = useMemo(
    () => summarizeHyp3CandidatesAndGroups(scenes, jobType),
    [scenes, jobType]
  );

  const singleRefDateKey = useMemo(() => {
    const found = activeInsarCandidates.find(
      (c) => c.granuleId === referenceGranuleId
    );
    return found?.dateKey ?? activeInsarCandidates[0]?.dateKey;
  }, [activeInsarCandidates, referenceGranuleId]);

  const computedPairStats = useMemo(() => {
    if (jobType === "INSAR_ISCE_MULTI_BURST") {
      const mode =
        pairingMode === "single_ref"
          ? "single_reference"
          : pairingMode === "sbas"
          ? "sbas"
          : "sequential";
      const unfiltered = buildMultiBurstPairs(activeInsarCandidates, {
        pairingMode: mode,
        referenceDateKey: singleRefDateKey,
        maxTemporalBaselineDays: null,
        maxPerpBaselineM: null,
      });
      const temporalOnly = buildMultiBurstPairs(activeInsarCandidates, {
        pairingMode: mode,
        referenceDateKey: singleRefDateKey,
        maxTemporalBaselineDays: maxTemporalDays,
        maxPerpBaselineM: null,
      });
      const bothFiltered = buildMultiBurstPairs(activeInsarCandidates, {
        pairingMode: mode,
        referenceDateKey: singleRefDateKey,
        maxTemporalBaselineDays: maxTemporalDays,
        maxPerpBaselineM,
        bperpByGranule,
      });
      return {
        pairs: [] as Hyp3CandidatePair[],
        unfilteredPairs: [] as Hyp3CandidatePair[],
        multiBurstPairs: bothFiltered,
        unfilteredMultiBurstPairs: unfiltered,
        temporalFilteredCount: Math.max(0, unfiltered.length - temporalOnly.length),
        perpFilteredCount: Math.max(0, temporalOnly.length - bothFiltered.length),
      };
    }

    if (jobType === "RTC_GAMMA") {
      return {
        pairs: [] as Hyp3CandidatePair[],
        unfilteredPairs: [] as Hyp3CandidatePair[],
        multiBurstPairs: [] as Hyp3MultiBurstPair[],
        unfilteredMultiBurstPairs: [] as Hyp3MultiBurstPair[],
        temporalFilteredCount: 0,
        perpFilteredCount: 0,
      };
    }

    if (pairingMode === "manual") {
      return {
        pairs: manualPairs,
        unfilteredPairs: manualPairs,
        multiBurstPairs: [] as Hyp3MultiBurstPair[],
        unfilteredMultiBurstPairs: [] as Hyp3MultiBurstPair[],
        temporalFilteredCount: 0,
        perpFilteredCount: 0,
      };
    }

    if (pairingMode === "single_ref") {
      const refId =
        referenceGranuleId || activeInsarCandidates[0]?.granuleId || "";
      const unfiltered = buildSingleReferencePairs(activeInsarCandidates, refId, {
        maxTemporalBaselineDays: null,
        maxPerpBaselineM: null,
      });
      const temporalOnly = buildSingleReferencePairs(activeInsarCandidates, refId, {
        maxTemporalBaselineDays: maxTemporalDays,
        maxPerpBaselineM: null,
      });
      const bothFiltered = buildSingleReferencePairs(activeInsarCandidates, refId, {
        maxTemporalBaselineDays: maxTemporalDays,
        maxPerpBaselineM,
        bperpByGranule,
      });
      return {
        pairs: bothFiltered,
        unfilteredPairs: unfiltered,
        multiBurstPairs: [] as Hyp3MultiBurstPair[],
        unfilteredMultiBurstPairs: [] as Hyp3MultiBurstPair[],
        temporalFilteredCount: Math.max(0, unfiltered.length - temporalOnly.length),
        perpFilteredCount: Math.max(0, temporalOnly.length - bothFiltered.length),
      };
    }

    if (pairingMode === "sbas") {
      const unfiltered = buildSbasThresholdPairs(activeInsarCandidates, {
        maxTemporalBaselineDays: null,
        maxPerpBaselineM: null,
      });
      const temporalOnly = buildSbasThresholdPairs(activeInsarCandidates, {
        maxTemporalBaselineDays: maxTemporalDays,
        maxPerpBaselineM: null,
      });
      const bothFiltered = buildSbasThresholdPairs(activeInsarCandidates, {
        maxTemporalBaselineDays: maxTemporalDays,
        maxPerpBaselineM,
        bperpByGranule,
      });
      return {
        pairs: bothFiltered,
        unfilteredPairs: unfiltered,
        multiBurstPairs: [] as Hyp3MultiBurstPair[],
        unfilteredMultiBurstPairs: [] as Hyp3MultiBurstPair[],
        temporalFilteredCount: Math.max(0, unfiltered.length - temporalOnly.length),
        perpFilteredCount: Math.max(0, temporalOnly.length - bothFiltered.length),
      };
    }

    const maxNeighbors = pairingMode === "sequential_2" ? 2 : 1;
    const unfiltered = buildSequentialPairs(activeInsarCandidates, {
      maxNeighbors,
      maxTemporalBaselineDays: null,
      maxPerpBaselineM: null,
    });
    const temporalOnly = buildSequentialPairs(activeInsarCandidates, {
      maxNeighbors,
      maxTemporalBaselineDays: maxTemporalDays,
      maxPerpBaselineM: null,
    });
    const bothFiltered = buildSequentialPairs(activeInsarCandidates, {
      maxNeighbors,
      maxTemporalBaselineDays: maxTemporalDays,
      maxPerpBaselineM,
      bperpByGranule,
    });
    return {
      pairs: bothFiltered,
      unfilteredPairs: unfiltered,
      multiBurstPairs: [] as Hyp3MultiBurstPair[],
      unfilteredMultiBurstPairs: [] as Hyp3MultiBurstPair[],
      temporalFilteredCount: Math.max(0, unfiltered.length - temporalOnly.length),
      perpFilteredCount: Math.max(0, temporalOnly.length - bothFiltered.length),
    };
  }, [
    bperpByGranule,
    jobType,
    pairingMode,
    activeInsarCandidates,
    referenceGranuleId,
    singleRefDateKey,
    manualPairs,
    maxPerpBaselineM,
    maxTemporalDays,
  ]);

  const activePairs = useMemo(
    () => computedPairStats.pairs.filter((p) => !excludedPairIds.has(p.id)),
    [computedPairStats.pairs, excludedPairIds]
  );

  const activeMultiBurstPairs = useMemo(
    () =>
      computedPairStats.multiBurstPairs.filter((p) => !excludedPairIds.has(p.id)),
    [computedPairStats.multiBurstPairs, excludedPairIds]
  );

  // Detect clean single differential pair (same track/direction, exactly 1 pair).
  const isTwoSceneSinglePair = useMemo(() => {
    if (jobType === "RTC_GAMMA") return false;
    if (jobType === "INSAR_ISCE_MULTI_BURST") {
      return groupReport.groups.length === 1 && activeMultiBurstPairs.length === 1;
    }
    return scenes.length === 2 && groupReport.groups.length === 1 && activePairs.length === 1;
  }, [
    activeMultiBurstPairs.length,
    activePairs.length,
    groupReport.groups.length,
    jobType,
    scenes.length,
  ]);

  // Auto-enable wrapped phase, DEM, and LOS displacement (0 extra HyP3 credits)
  // once per unique 2-scene differential pair without overriding subsequent manual toggles.
  useEffect(() => {
    if (!isTwoSceneSinglePair) {
      lastTwoSceneAutoPresetSigRef.current = null;
      return;
    }
    const pairSig = scenes.map((s) => s.scene_id).sort().join("|");
    if (lastTwoSceneAutoPresetSigRef.current === pairSig) return;
    lastTwoSceneAutoPresetSigRef.current = pairSig;
    setWorkflowFamily("dinsar");
    if (jobType === "INSAR_GAMMA") {
      setInsarIncludeWrappedPhase(true);
      setInsarIncludeDem(true);
      setInsarIncludeDisplacement(true);
    }
  }, [isTwoSceneSinglePair, jobType, scenes]);

  const handleOpenHyp3DinsarPair = useCallback(
    async (inputPath: string, sourceJobId?: string) => {
      const cleaned = inputPath.trim();
      if (!cleaned) return;
      if (sourceJobId) {
        setOpeningDinsarJobId(sourceJobId);
      } else {
        setOpeningLocalHyp3Pair(true);
      }
      try {
        const result = await insarDinsarPrepareHyp3Pair({
          input_path: cleaned,
          layer_kind: "los_displacement",
          min_coherence: 0.25,
          apply_water_mask: true,
          fringe_scale: 1.0,
        });
        setActiveDinsarPair(result);
        setWorkflowFamily("dinsar");
        const layer = buildHyp3DinsarOverlayLayer(result);
        onPushToMap?.(layer);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: extractHyp3ErrorMessage(err),
        });
      } finally {
        if (sourceJobId) {
          setOpeningDinsarJobId((cur) => (cur === sourceJobId ? null : cur));
        } else {
          setOpeningLocalHyp3Pair(false);
        }
      }
    },
    [onPushToMap],
  );

  const handleReopenActiveDinsarMap = useCallback(() => {
    if (!activeDinsarPair || !onPushToMap) return;
    onPushToMap(buildHyp3DinsarOverlayLayer(activeDinsarPair));
  }, [activeDinsarPair, onPushToMap]);

  const temporalFilteredCount = computedPairStats.temporalFilteredCount;
  const perpFilteredCount = computedPairStats.perpFilteredCount;

  const { baselineNetwork, secondaryBaselineNetwork, activeCoherenceText, secondaryCoherenceText } =
    useMemo(() => {
      if (jobType === "RTC_GAMMA" || activeInsarCandidates.length === 0 || !activeStack) {
        return {
          baselineNetwork: null,
          secondaryBaselineNetwork: null,
          activeCoherenceText: null,
          secondaryCoherenceText: null,
        };
      }

      const buildInputsForStack = (stack: typeof activeStack) =>
        jobType === "INSAR_ISCE_MULTI_BURST"
          ? buildMultiBurstDateNetworkInputs({
              stack,
              includedPairs: activeMultiBurstPairs,
              unfilteredPairs: computedPairStats.unfilteredMultiBurstPairs,
              excludedPairIds,
              bperpByGranule,
              maxTemporalDays,
              maxPerpBaselineM,
            })
          : buildTrackDateNetworkInputs({
              stack,
              includedPairs: activePairs,
              unfilteredPairs: computedPairStats.unfilteredPairs,
              excludedPairIds,
              bperpByGranule,
              maxTemporalDays,
              maxPerpBaselineM,
            });

      const primaryMapped = buildInputsForStack(activeStack);
      const primaryRefNodeId = activeStackReferenceDate
        ? primaryMapped.epochNodes.find((n) => n.dateKey === activeStackReferenceDate)?.granuleId
        : undefined;
      const primaryCoh = coherenceByStack[activeStack.stackKey];

      const secondaryMapped =
        baselineViewMode === "dual" && secondaryStack
          ? buildInputsForStack(secondaryStack)
          : null;
      const secondaryRefNodeId =
        secondaryMapped && secondaryStackReferenceDate
          ? secondaryMapped.epochNodes.find((n) => n.dateKey === secondaryStackReferenceDate)
              ?.granuleId
          : undefined;
      const secondaryCoh = secondaryStack ? coherenceByStack[secondaryStack.stackKey] : undefined;

      // Compute unified Bperp Y-axis domain when dual-orbit view is active
      let yDomainOverride: [number, number] | null = null;
      if (secondaryMapped) {
        const vals = [
          ...Object.values(primaryMapped.perpendicularBaselines),
          ...Object.values(secondaryMapped.perpendicularBaselines),
        ].filter((v): v is number => typeof v === "number" && Number.isFinite(v));
        if (vals.length >= 2) {
          const lo = Math.min(...vals, 0);
          const hi = Math.max(...vals, 0);
          const dy = Math.max(hi - lo, 40);
          yDomainOverride = [lo - 0.14 * dy, hi + 0.15 * dy];
        }
      }

      const primaryNet = buildInsarBaselineNetwork({
        candidates: primaryMapped.epochNodes,
        includedPairs: primaryMapped.includedPairs,
        excludedPairs: primaryMapped.excludedPairs,
        perpendicularBaselines: primaryMapped.perpendicularBaselines,
        pairCoherences: primaryCoh,
        coherenceThreshold,
        referenceNodeId: primaryRefNodeId,
        lineColor: BASELINE_PLOT_PALETTE.teal,
        yDomainOverride,
      });

      const secondaryNet = secondaryMapped
        ? buildInsarBaselineNetwork({
            candidates: secondaryMapped.epochNodes,
            includedPairs: secondaryMapped.includedPairs,
            excludedPairs: secondaryMapped.excludedPairs,
            perpendicularBaselines: secondaryMapped.perpendicularBaselines,
            pairCoherences: secondaryCoh,
            coherenceThreshold,
            referenceNodeId: secondaryRefNodeId,
            lineColor: BASELINE_PLOT_PALETTE.blue,
            yDomainOverride,
          })
        : null;

      return {
        baselineNetwork: primaryNet,
        secondaryBaselineNetwork: secondaryNet,
        activeCoherenceText: primaryCoh ? serializeCoherenceTableText(primaryCoh) : null,
        secondaryCoherenceText: secondaryCoh ? serializeCoherenceTableText(secondaryCoh) : null,
      };
    }, [
      activeInsarCandidates.length,
      activeMultiBurstPairs,
      activePairs,
      activeStack,
      activeStackReferenceDate,
      baselineViewMode,
      bperpByGranule,
      coherenceByStack,
      coherenceThreshold,
      computedPairStats.unfilteredMultiBurstPairs,
      computedPairStats.unfilteredPairs,
      excludedPairIds,
      jobType,
      maxPerpBaselineM,
      maxTemporalDays,
      secondaryStack,
      secondaryStackReferenceDate,
    ]);

  const builtJobs: Hyp3NewJobRequest[] = useMemo(() => {
    const cleanName = jobName.trim() || undefined;

    if (jobType === "RTC_GAMMA") {
      return grdOrSlcCandidates.map((c) => ({
        job_type: "RTC_GAMMA",
        name: cleanName,
        job_parameters: {
          granules: [c.granuleId],
          resolution: rtcResolution,
          dem_name: "copernicus",
          radiometry: rtcRadiometry,
          scale: rtcScale,
          speckle_filter: rtcSpeckleFilter,
          dem_matching: rtcDemMatching,
          include_dem: rtcIncludeDem,
          include_inc_map: rtcIncludeIncMap,
          include_scattering_area: rtcIncludeScattering,
          include_rgb: rtcIncludeRgb,
        },
      }));
    }

    if (jobType === "INSAR_GAMMA") {
      const pf = Number(insarPhaseFilter);
      const phaseFilter = Number.isFinite(pf)
        ? Math.min(1, Math.max(0, pf))
        : 0.6;
      return activePairs.map((pair, idx) => {
        const allowAncillary = !firstPairOnlyAncillary || idx === 0;
        return {
          job_type: "INSAR_GAMMA",
          name: cleanName,
          job_parameters: {
            granules: [pair.reference.granuleId, pair.secondary.granuleId],
            looks: insarLooks,
            phase_filter_parameter: phaseFilter,
            include_dem: allowAncillary ? insarIncludeDem : false,
            include_inc_map: allowAncillary ? insarIncludeIncMap : false,
            include_look_vectors: insarIncludeLookVectors,
            include_los_displacement: insarIncludeDisplacement,
            include_displacement_maps: insarIncludeDisplacement,
            include_wrapped_phase: insarIncludeWrappedPhase,
            apply_water_mask: insarWaterMask,
          },
        };
      });
    }

    if (jobType === "INSAR_ISCE_BURST") {
      return activePairs.map((pair) => ({
        job_type: "INSAR_ISCE_BURST",
        name: cleanName,
        job_parameters: {
          granules: [pair.reference.granuleId, pair.secondary.granuleId],
          looks: burstLooks,
          apply_water_mask: burstWaterMask,
        },
      }));
    }

    return activeMultiBurstPairs.map((mb) => ({
      job_type: "INSAR_ISCE_MULTI_BURST",
      name: cleanName,
      job_parameters: {
        reference: mb.referenceIds,
        secondary: mb.secondaryIds,
        looks: burstLooks,
        apply_water_mask: burstWaterMask,
      },
    }));
  }, [
    jobName,
    jobType,
    grdOrSlcCandidates,
    rtcResolution,
    rtcRadiometry,
    rtcScale,
    rtcSpeckleFilter,
    rtcDemMatching,
    rtcIncludeDem,
    rtcIncludeIncMap,
    rtcIncludeScattering,
    rtcIncludeRgb,
    activePairs,
    firstPairOnlyAncillary,
    insarLooks,
    insarPhaseFilter,
    insarIncludeDem,
    insarIncludeIncMap,
    insarIncludeLookVectors,
    insarIncludeDisplacement,
    insarIncludeWrappedPhase,
    insarWaterMask,
    burstLooks,
    burstWaterMask,
    activeMultiBurstPairs,
  ]);

  const effectiveCosts = accountCosts?.costs ?? getHyp3DefaultCosts();
  const estimatedCredits = useMemo(
    () => estimateBatchCredits(builtJobs, effectiveCosts),
    [builtJobs, effectiveCosts]
  );

  const remainingCredits = accountCosts?.user.remaining_credits ?? null;
  const insufficientCredits =
    remainingCredits !== null &&
    remainingCredits !== undefined &&
    estimatedCredits > remainingCredits;

  const canRunActions =
    readiness === "ready" && builtJobs.length > 0 && !validating && !submitting;

  const handleTogglePairExclude = useCallback(
    (pairId: string, currentlyExcluded: boolean) => {
      if (pairingMode === "manual") {
        setManualPairs((prev) => prev.filter((p) => p.id !== pairId));
        return;
      }
      setExcludedPairIds((prev) => {
        const next = new Set(prev);
        if (currentlyExcluded) {
          next.delete(pairId);
        } else {
          next.add(pairId);
        }
        return next;
      });
    },
    [pairingMode]
  );

  const handleTogglePairIds = useCallback(
    (pairIds: string[], currentlyExcluded: boolean) => {
      if (pairIds.length === 0) return;
      if (pairingMode === "manual") {
        const idSet = new Set(pairIds);
        setManualPairs((prev) => prev.filter((p) => !idSet.has(p.id)));
        return;
      }
      setExcludedPairIds((prev) => {
        const next = new Set(prev);
        for (const pairId of pairIds) {
          if (currentlyExcluded) {
            next.delete(pairId);
          } else {
            next.add(pairId);
          }
        }
        return next;
      });
    },
    [pairingMode]
  );

  const handleSelectReferenceDate = useCallback(
    (dateKey: string) => {
      if (!activeStack) return;
      setReferenceDateByStack((prev) => ({
        ...prev,
        [activeStack.stackKey]: dateKey,
      }));
      const repId = activeStack.representativeGranuleByDate[dateKey];
      if (repId) {
        setReferenceGranuleId(repId);
      }
    },
    [activeStack]
  );

  const handleSelectSecondaryReferenceDate = useCallback(
    (dateKey: string) => {
      if (!secondaryStack) return;
      setReferenceDateByStack((prev) => ({
        ...prev,
        [secondaryStack.stackKey]: dateKey,
      }));
    },
    [secondaryStack]
  );

  const handleImportCoherenceText = useCallback(
    (rawText: string) => {
      if (!activeStack) return;
      try {
        const parsed = parseCoherenceTableText(rawText);
        if (parsed.count === 0) {
          emitTopToast({
            tone: "danger",
            text: t("panels.hyp3.baselineCoherenceEmptyWarning"),
          });
          return;
        }
        setCoherenceByStack((prev) => ({
          ...prev,
          [activeStack.stackKey]: parsed.table,
        }));
        emitTopToast({
          tone: "success",
          text: t("panels.hyp3.baselineCoherenceImported", {
            count: String(parsed.count),
          }),
        });
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: extractHyp3ErrorMessage(err),
        });
      }
    },
    [activeStack, t]
  );

  const handleClearCoherence = useCallback(() => {
    if (!activeStack) return;
    setCoherenceByStack((prev) => {
      const next = { ...prev };
      delete next[activeStack.stackKey];
      return next;
    });
  }, [activeStack]);

  const handleSelectReferenceGranule = useCallback(
    (granuleId: string) => {
      setReferenceGranuleId(granuleId);
      const found = activeInsarCandidates.find((c) => c.granuleId === granuleId);
      if (found && activeStack && activeStack.dates.includes(found.dateKey)) {
        setReferenceDateByStack((prev) => ({
          ...prev,
          [activeStack.stackKey]: found.dateKey,
        }));
      }
    },
    [activeInsarCandidates, activeStack]
  );

  const handleAddManualPair = () => {
    const ref = activeInsarCandidates.find((c) => c.granuleId === manualRefId);
    const sec = activeInsarCandidates.find((c) => c.granuleId === manualSecId);
    if (!ref || !sec || ref.granuleId === sec.granuleId) return;
    const id = `${ref.granuleId}::${sec.granuleId}`;
    setManualPairs((prev) => {
      if (prev.some((p) => p.id === id)) return prev;
      const ms1 = Date.parse(ref.acquisitionDatetime);
      const ms2 = Date.parse(sec.acquisitionDatetime);
      const days =
        Number.isFinite(ms1) && Number.isFinite(ms2)
          ? Math.round(Math.abs(ms2 - ms1) / 86_400_000)
          : null;
      return [...prev, { id, reference: ref, secondary: sec, temporalDays: days }];
    });
  };

  const handleValidateOnly = async () => {
    if (!canRunActions) return;
    setValidating(true);
    setValidateBanner(null);
    setSubmitError(null);
    insarErrorCodeRef.current.submit = null;
    try {
      const res = await hyp3ValidateJobs(deployment, builtJobs);
      setValidateBanner(
        t("panels.hyp3.validateSuccess", {
          count: String(res.server_validated_count),
        })
      );
    } catch (err) {
      insarErrorCodeRef.current.submit = extractInsarErrorCode(err);
      setSubmitError(extractHyp3ErrorMessage(err));
    } finally {
      setValidating(false);
    }
  };

  const handleSubmit = async () => {
    if (!canRunActions || insufficientCredits) return;
    setSubmitting(true);
    setValidateBanner(null);
    setSubmitError(null);
    insarErrorCodeRef.current.submit = null;
    try {
      const res = await hyp3SubmitJobs(deployment, builtJobs);
      if (res.partial_error) {
        insarErrorCodeRef.current.submit = null;
        setSubmitError(
          t("panels.hyp3.partialSubmitNotice", {
            count: String(res.submitted_jobs.length),
            failedFrom: String((res.failed_from_index ?? 0) + 1),
            error: res.partial_error,
          })
        );
        return;
      }
      emitTopToast({
        tone: "success",
        text: t("panels.hyp3.submitSuccessToast", {
          count: String(res.submitted_jobs.length),
        }),
      });
      setActiveModule("02");
      void refreshLocalState();
      onSubmitted?.();
    } catch (err) {
      insarErrorCodeRef.current.submit = extractInsarErrorCode(err);
      setSubmitError(extractHyp3ErrorMessage(err));
    } finally {
      setSubmitting(false);
    }
  };

  const jobTypeOptions = [
    {
      value: "RTC_GAMMA",
      label: t("panels.hyp3.typeRtcGamma"),
      disabled: grdOrSlcCandidates.length === 0,
    },
    {
      value: "INSAR_GAMMA",
      label: t("panels.hyp3.typeInsarGamma"),
      disabled: slcCandidates.length < 2,
    },
    {
      value: "INSAR_ISCE_BURST",
      label: t("panels.hyp3.typeInsarBurst"),
      disabled: burstCandidates.length < 2,
    },
    {
      value: "INSAR_ISCE_MULTI_BURST",
      label: t("panels.hyp3.typeInsarMultiBurst"),
      disabled: burstCandidates.length < 2,
    },
  ];

  const deploymentOptions = [
    { value: "basic", label: t("panels.hyp3.deploymentBasic") },
    { value: "plus", label: t("panels.hyp3.deploymentPlus") },
  ];

  const pairingOptions = [
    { value: "sequential_1", label: t("panels.hyp3.pairingSequential1") },
    { value: "sequential_2", label: t("panels.hyp3.pairingSequential2") },
    { value: "sbas", label: t("panels.hyp3.pairingSbas") },
    { value: "single_ref", label: t("panels.hyp3.pairingSingleRef") },
    ...(jobType !== "INSAR_ISCE_MULTI_BURST"
      ? [{ value: "manual", label: t("panels.hyp3.pairingManual") }]
      : []),
  ];

  // Only the available cloud engine is listed; the unimplemented local Burst complex
  // stack option is intentionally hidden until that pipeline ships.
  const engineOptions = [{ value: "hyp3", label: t("panels.hyp3.engineHyp3Option") }];

  const showBurstTip =
    burstCandidates.length === 0 &&
    slcCandidates.length >= 2 &&
    jobType === "INSAR_GAMMA";

  const handleApplyMintpyPreset = () => {
    setInsarIncludeDem(true);
    setInsarIncludeIncMap(true);
    setInsarIncludeLookVectors(true);
    setInsarIncludeDisplacement(true);
    setFirstPairOnlyAncillary(true);
    emitTopToast({
      tone: "success",
      text: t("panels.hyp3.mintpyPresetAppliedToast"),
    });
  };

  const composeDiagnosticCount =
    (readiness !== "ready" ? 1 : 0) +
    (accountError ? 1 : 0) +
    (submitError ? 1 : 0) +
    (insufficientCredits ? 1 : 0);

  const activePairCount =
    jobType === "INSAR_ISCE_MULTI_BURST"
      ? activeMultiBurstPairs.length
      : activePairs.length;

  const earthdataReady = readiness === "ready";
  const creditsSummary = !earthdataReady
    ? t("panels.hyp3.creditsNeedAccount")
    : loadingAccount
      ? t("panels.hyp3.creditsLoading")
      : accountCosts === null
        ? accountError
          ? t("panels.hyp3.creditsNeedAccount")
          : "—"
        : remainingCredits === null || remainingCredits === undefined
          ? t("panels.hyp3.creditsUnlimited")
          : t("panels.hyp3.creditsRemaining", {
              remaining: remainingCredits.toLocaleString("en-US"),
            });
  const effectiveMintpyReady = inversionRuntime
    ? inversionRuntime.mintpyReady
    : entryMintpyReady;
  const effectiveMintpyLabel = inversionRuntime
    ? inversionRuntime.envLabel
    : entryMintpyLabel;
  const effectiveProbingMintpy = inversionRuntime
    ? inversionRuntime.probing
    : entryMintpyProbing;
  const effectiveStackCount =
    inversionRuntime?.stackCount ?? entryStackCount ?? readyBatchCount;

  const stepHeaderTitle = (() => {
    switch (activeModule) {
      case "01":
        return t("panels.hyp3.workflowStep01Title");
      case "02":
        return t("panels.hyp3.workflowStep02Title");
      case "03":
        return t("panels.hyp3.workflowStep03Title");
      case "04":
        return t("panels.hyp3.workflowStep04Title");
      case "05":
        return t("panels.hyp3.workflowStep05Title");
    }
  })();

  const isCompactAssistantViewport = useCallback(
    () => typeof window !== "undefined" && window.innerWidth < 1440,
    []
  );

  const setAssistantOpenDocked = useCallback(
    (nextOpen: boolean) => {
      if (nextOpen && isCompactAssistantViewport()) {
        autoCollapsedPanesRef.current = {
          compose: composeRightPaneOpen || autoCollapsedPanesRef.current.compose,
          step03: step03RightPaneOpen || autoCollapsedPanesRef.current.step03,
          step04: step04LeftPaneOpen || autoCollapsedPanesRef.current.step04,
        };
        setComposeRightPaneOpen(false);
        setStep03RightPaneOpen(false);
        setStep04LeftPaneOpen(false);
      } else if (!nextOpen) {
        const restore = autoCollapsedPanesRef.current;
        autoCollapsedPanesRef.current = { compose: false, step03: false, step04: false };
        if (restore.compose) setComposeRightPaneOpen(true);
        if (restore.step03) setStep03RightPaneOpen(true);
        if (restore.step04) setStep04LeftPaneOpen(true);
      }
      setAssistantOpen(nextOpen);
    },
    [
      isCompactAssistantViewport,
      composeRightPaneOpen,
      step03RightPaneOpen,
      step04LeftPaneOpen,
    ]
  );

  const handleToggleComposeRightPane = useCallback(() => {
    setComposeRightPaneOpen((prev) => {
      const next = !prev;
      if (next && isCompactAssistantViewport()) {
        const restore = autoCollapsedPanesRef.current;
        autoCollapsedPanesRef.current = { compose: false, step03: false, step04: false };
        if (restore.step03) setStep03RightPaneOpen(true);
        if (restore.step04) setStep04LeftPaneOpen(true);
        setAssistantOpen(false);
      }
      return next;
    });
  }, [isCompactAssistantViewport]);

  const handleToggleStep03RightPane = useCallback(() => {
    setStep03RightPaneOpen((prev) => {
      const next = !prev;
      if (next && isCompactAssistantViewport()) {
        const restore = autoCollapsedPanesRef.current;
        autoCollapsedPanesRef.current = { compose: false, step03: false, step04: false };
        if (restore.compose) setComposeRightPaneOpen(true);
        if (restore.step04) setStep04LeftPaneOpen(true);
        setAssistantOpen(false);
      }
      return next;
    });
  }, [isCompactAssistantViewport]);

  const handleToggleStep04LeftPane = useCallback(() => {
    setStep04LeftPaneOpen((prev) => {
      const next = !prev;
      if (next && isCompactAssistantViewport()) {
        const restore = autoCollapsedPanesRef.current;
        autoCollapsedPanesRef.current = { compose: false, step03: false, step04: false };
        if (restore.compose) setComposeRightPaneOpen(true);
        if (restore.step03) setStep03RightPaneOpen(true);
        setAssistantOpen(false);
      }
      return next;
    });
  }, [isCompactAssistantViewport]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onResize = () => {
      if (window.innerWidth < 1440 && assistantOpen) {
        if (composeRightPaneOpen) {
          autoCollapsedPanesRef.current.compose = true;
          setComposeRightPaneOpen(false);
        }
        if (step03RightPaneOpen) {
          autoCollapsedPanesRef.current.step03 = true;
          setStep03RightPaneOpen(false);
        }
        if (step04LeftPaneOpen) {
          autoCollapsedPanesRef.current.step04 = true;
          setStep04LeftPaneOpen(false);
        }
      }
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [assistantOpen, composeRightPaneOpen, step03RightPaneOpen, step04LeftPaneOpen]);

  const triggerAssistantScenario = useCallback(
    (scenario: InsarAssistantScenario, detail?: string | null) => {
      assistantPromptNonceRef.current += 1;
      const prompt = buildInsarScenarioPrompt(scenario, t, detail);
      setPendingAssistantPrompt({
        nonce: assistantPromptNonceRef.current,
        prompt,
        scenario,
      });
      setAssistantOpenDocked(true);
    },
    [setAssistantOpenDocked, t]
  );

  const currentAssistantParams = useMemo<InsarCurrentParamsSnapshot>(() => {
    return {
      maxTemporalBaselineDays: maxTemporalDaysText.trim(),
      maxPerpendicularBaselineMeters: maxPerpBaselineText.trim(),
      coherenceThreshold: step04Params.coherenceThreshold,
      tropoMethod: step04Params.tropoMethod,
      unwrapErrorMethod: step04Params.unwrapErrorMethod,
      referenceLalo: step04Params.referenceLalo,
    };
  }, [maxTemporalDaysText, maxPerpBaselineText, step04Params]);

  const handleApplyParamSuggestions = useCallback(
    (patch: InsarParamPatch) => {
      if (typeof patch.maxTemporalBaselineDays === "number") {
        setMaxTemporalDaysText(String(patch.maxTemporalBaselineDays));
      }
      if (typeof patch.maxPerpendicularBaselineMeters === "number") {
        setMaxPerpBaselineText(String(patch.maxPerpendicularBaselineMeters));
      }
      if (
        patch.coherenceThreshold !== undefined ||
        patch.tropoMethod !== undefined ||
        patch.unwrapErrorMethod !== undefined ||
        patch.referenceLalo !== undefined
      ) {
        step04PatchNonceRef.current += 1;
        setStep04ParamPatch({ nonce: step04PatchNonceRef.current, patch });
      }
      emitTopToast({
        tone: "success",
        text: t("panels.hyp3.insarAssistantParamApplied"),
      });
    },
    [t]
  );

  // WS2: keep the last few real diagnostics with the module/time they occurred
  // in. Capturing at occurrence time means switching steps later cannot rewrite
  // an old error's source module, and a missing time stays `unknown`. A recurring
  // signature is moved to the front with a fresh timestamp instead of being
  // suppressed forever by process-lifetime deduplication.
  const [insarErrorLog, setInsarErrorLog] = useState<InsarRecentErrorInput[]>([]);
  const activeModuleRef = useRef(activeModule);
  activeModuleRef.current = activeModule;
  const recordInsarError = useCallback(
    (fallbackCode: string, message: string | null | undefined, realCode?: string | null) => {
      if (!message) return;
      const errorCode = realCode && realCode.trim() ? realCode.trim() : fallbackCode;
      setInsarErrorLog((prev) =>
        [
          {
            module: activeModuleRef.current,
            errorCode,
            message,
            occurredAt: new Date().toISOString(),
          },
          ...prev.filter((item) => item.errorCode !== errorCode || item.message !== message),
        ].slice(0, INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS),
      );
    },
    [],
  );
  useEffect(() => {
    recordInsarError(
      "inversion_diagnostic",
      inversionRuntime?.activeError,
      inversionRuntime?.activeErrorCode,
    );
  }, [inversionRuntime?.activeError, inversionRuntime?.activeErrorCode, recordInsarError]);
  useEffect(() => {
    recordInsarError("submit", submitError, insarErrorCodeRef.current.submit);
  }, [submitError, recordInsarError]);
  useEffect(() => {
    recordInsarError("baseline", baselinesError, insarErrorCodeRef.current.baseline);
  }, [baselinesError, recordInsarError]);
  useEffect(() => {
    recordInsarError("account", accountError, insarErrorCodeRef.current.account);
  }, [accountError, recordInsarError]);

  // WS2: rebuild the structured, whitelist-only snapshot from the latest state
  // on every render (no long-lived memo with a stale captured_at). It is
  // passive background context, never an instruction or an authorization.
  const computeAssistantInsarContext = () => {
    const countsByStatus: Record<string, number> = {};
    for (const tracked of localJobs) {
      const status = tracked.job.status_code || "UNKNOWN";
      countsByStatus[status] = (countsByStatus[status] ?? 0) + 1;
    }

    const samplePairs =
      jobType === "INSAR_ISCE_MULTI_BURST"
        ? activeMultiBurstPairs.map((pair) => ({
            reference: pair.referenceDate,
            secondary: pair.secondaryDate,
          }))
        : activePairs.map((pair) => ({
            reference: pair.reference.dateKey,
            secondary: pair.secondary.dateKey,
          }));

    const recentJobs = localJobs.map((tracked) => ({
      jobId: tracked.job.job_id,
      jobType: tracked.job.job_type,
      status: tracked.job.status_code,
      deployment: tracked.deployment,
    }));

    const stageRecords = inversionRuntime?.stageRecords ?? [];
    const completedSteps = countCompletedInsarSteps(stageRecords);
    const stageFailed = stageRecords.filter((record) => record.status === "failed").length;
    const effectiveProjectId =
      activeProjectId ?? activeProjectRef.current?.manifest.project_id ?? null;

    const overviewStats = inversionRuntime?.overviewStats ?? null;
    const validPixels =
      overviewStats?.full_valid_pixels ?? overviewStats?.valid_sampled_pixels ?? null;
    const minSpatialCoh =
      overviewStats?.applied_min_spatial_coh ?? inversionRuntime?.velocityMinSpatialCoh ?? null;

    const overviewMetrics =
      overviewStats || typeof minSpatialCoh === "number"
        ? {
            min_mm_yr: overviewStats?.min_mm_yr ?? null,
            max_mm_yr: overviewStats?.max_mm_yr ?? null,
            mean_mm_yr: overviewStats?.mean_mm_yr ?? null,
            p98_abs_mm_yr: overviewStats?.p98_abs_mm_yr ?? null,
            sigma_mad_mm_yr: overviewStats?.sigma_mad_mm_yr ?? null,
            valid_pixels: validPixels,
            min_spatial_coh: minSpatialCoh,
          }
        : null;

    const resultMetrics = inversionRuntime
      ? {
          epochs: inversionRuntime.epochCount,
          pairs: inversionRuntime.pairCount,
          steps_completed: completedSteps.length,
          steps_total: INSAR_PIPELINE_DISPLAY_STAGE_COUNT,
          steps_failed: stageFailed,
          ...(inversionRuntime.resultMeta ? { summary: inversionRuntime.resultMeta } : {}),
        }
      : null;

    const isDinsarFamily = workflowFamily === "dinsar";
    const summaryParts: string[] = [];
    if (isDinsarFamily) {
      summaryParts.push("workflow=dinsar");
      if (activeDinsarPair) {
        summaryParts.push(
          `pair=${activeDinsarPair.reference_date || "?"}->${activeDinsarPair.secondary_date || "?"}`,
        );
      }
    } else {
      if (inversionRuntime?.activeStackName) {
        summaryParts.push(`${inversionRuntime.epochCount} epochs / ${inversionRuntime.pairCount} pairs`);
      }
      if (baselineNetwork) {
        summaryParts.push(
          `components=${baselineNetwork.componentCount} (${baselineNetwork.componentCount <= 1 ? "connected" : "disconnected"})`
        );
      }
      summaryParts.push(`pairing=${pairingMode}`);
      if (pairingMode !== "manual") {
        summaryParts.push(`maxTemp=${maxTemporalDaysText.trim() || "0"}d`);
        summaryParts.push(`maxBperp=${maxPerpBaselineText.trim() || "0"}m`);
      }
      summaryParts.push(
        `step04(tropo=${step04Params.tropoMethod}, unwrap=${step04Params.unwrapErrorMethod}, coh=${step04Params.coherenceThreshold.trim() || "0.4"}, ref=${step04Params.referenceLalo.trim() || "auto"})`
      );
    }

    const activeDinsarForContext = isDinsarFamily ? activeDinsarPair : null;
    const activeSbasOverview = isDinsarFamily ? null : overviewMetrics;
    const activeSbasResults = isDinsarFamily ? null : resultMetrics;
    const activeSbasQuality = isDinsarFamily ? null : (inversionRuntime?.modeQuality ?? null);

    return buildInsarLiveContextSnapshot({
      activeModule,
      stage: activeDinsarForContext ? "dinsar_single_pair_analysis" : undefined,
      stageLabel: activeDinsarForContext ? "Cloud HyP3 Single-Pair D-InSAR" : stepHeaderTitle,
      earthdataReady,
      earthdataStatus: readiness,
      mintpyReady: effectiveMintpyReady,
      mintpyVersion: effectiveMintpyLabel || null,
      remainingCredits,
      quotaLimit: accountCosts?.user.credits_per_month ?? null,
      estimatedPendingCost: estimatedCredits,
      currencyUnit: "credits",
      sceneCount: scenes.length,
      pairCount: activePairCount,
      multiBurstPairCount: activeMultiBurstPairs.length,
      samplePairs,
      countsByStatus,
      recentJobs,
      // Real stack readiness / network identity strictly from the active workflow family.
      stackReady: isDinsarFamily
        ? Boolean(activeDinsarForContext)
        : (inversionRuntime?.stackReady ?? false),
      networkSummary: summaryParts.join("; "),
      pipelineStatus: isDinsarFamily
        ? (activeDinsarForContext ? "completed" : "idle")
        : (inversionRuntime?.pipelineState ?? "idle"),
      completedSteps: isDinsarFamily ? [] : completedSteps,
      activeProjectId: effectiveProjectId,
      overviewMetrics: activeSbasOverview,
      dinsarPair: activeDinsarForContext
        ? {
            pairId: activeDinsarForContext.pair_id,
            referenceDate: activeDinsarForContext.reference_date,
            secondaryDate: activeDinsarForContext.secondary_date,
            passDirection: activeDinsarForContext.pass_direction,
            baselineM: activeDinsarForContext.baseline_m,
            activeLayerKind: activeDinsarForContext.active_layer_kind,
            wrappedSource: activeDinsarForContext.wrapped_source,
            fringeScale: activeDinsarForContext.fringe_scale,
            fringeMm: activeDinsarForContext.fringe_mm,
            minMm: activeDinsarForContext.stats?.min_mm,
            maxMm: activeDinsarForContext.stats?.max_mm,
            p98Mm: activeDinsarForContext.stats?.p98_mm,
            medianCoherence: activeDinsarForContext.stats?.median_coherence,
            validRatio: activeDinsarForContext.stats?.valid_ratio,
            referenceLat: activeDinsarForContext.reference_lat,
            referenceLon: activeDinsarForContext.reference_lon,
          }
        : null,
      resultMetrics: activeSbasResults,
      modeQuality: activeSbasQuality,
      recentErrors:
        activeModule === "05"
          ? insarErrorLog.filter((item) => item.module === "05")
          : insarErrorLog,
    });
  };
  const assistantInsarContext = computeAssistantInsarContext();

  return (
    <div
      data-testid="insar-processing-page"
      className="flex flex-1 min-w-0 h-full overflow-hidden bg-sp-surface text-sp-text"
    >
      {/* Main Column: Shared Beta Notice + Workbench OR Classic 01-05 Stepper */}
      <div className="flex flex-1 min-w-0 flex-col h-full overflow-hidden">
        {!betaBannerDismissed && (
          <div
            data-testid="insar-beta-banner"
            role="status"
            className="shrink-0 border-b border-sp-line bg-sp-surface-muted/80 px-3 py-1.5 flex items-center justify-between gap-2 text-xs text-sp-text-secondary"
          >
            <div className="flex items-center gap-2 min-w-0">
              <FlaskConical className="h-3.5 w-3.5 text-sp-accent shrink-0" strokeWidth={1.75} />
              <span className="truncate" title={t("panels.hyp3.betaBannerNotice")}>
                {t("panels.hyp3.betaBannerNotice")}
              </span>
            </div>
            <button
              type="button"
              data-testid="insar-beta-banner-dismiss-btn"
              onClick={() => {
                setBetaBannerDismissed(true);
                persistBetaBannerDismissed();
              }}
              aria-label={t("panels.hyp3.betaBannerDismiss")}
              title={t("panels.hyp3.betaBannerDismiss")}
              className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0"
            >
              <X className="h-3 w-3" strokeWidth={1.75} />
            </button>
          </div>
        )}

        {viewMode === "workbench" && scenes.length > 0 && (
          <div
            data-testid="insar-workbench-staged-banner"
            role="status"
            className="shrink-0 border-b border-sp-line bg-sp-accent/5 px-3 py-1.5 flex items-center justify-between gap-2 text-xs text-sp-text"
          >
            <div className="flex items-center gap-2 min-w-0">
              <Layers className="h-3.5 w-3.5 text-sp-accent shrink-0" strokeWidth={1.75} />
              <span className="truncate font-medium">
                {t("panels.hyp3.workbenchStagedScenesBanner", {
                  count: String(scenes.length),
                })}
              </span>
            </div>
            <button
              type="button"
              data-testid="insar-workbench-open-pairing-btn"
              onClick={() => {
                setActiveModule("01");
                setViewMode("classic_steps");
              }}
              className="eo-settings-btn-primary h-6 px-2.5 text-xs whitespace-nowrap shrink-0"
            >
              {t("panels.hyp3.workbenchOpenPairingBtn")}
            </button>
          </div>
        )}

      {viewMode === "workbench" && (
        <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
        <InsarStandardWorkbenchView
          active={active && viewMode === "workbench"}
          onSwitchToClassicStep={(step) => {
            if (step) setActiveModule(step);
            setViewMode("classic_steps");
          }}
          earthdataReady={earthdataReady}
          creditsSummary={creditsSummary}
          mintpyReady={effectiveMintpyReady}
          mintpyLabel={effectiveMintpyLabel}
          assistantOpen={assistantOpen}
          onToggleAssistant={() => setAssistantOpenDocked(!assistantOpen)}
          onOpenAccountSettings={onOpenAccountSettings}
          onOpenRuntimeSettings={onOpenRuntimeSettings}
          backgroundJobStatus={backgroundJobStatus}
          onCloudJobsNodeActiveChange={setIsWorkbenchJobsNodeSelected}
          scenes={scenes}
          pairingNetwork={baselineNetwork}
          availableStacks={entryStacks}
          jobsPanelNode={
            <Hyp3JobsPanel
              active={active && viewMode === "workbench"}
              deployment={deployment}
              hideHeader={true}
              onOpenAccountSettings={onOpenAccountSettings}
              onJobsChange={setLocalJobs}
              onAccountChange={setAccountCosts}
              onDownloadCompleted={handlePanelDownloadCompleted}
              onPollingActiveChange={setWorkbenchJobsPolling}
              onDiagnoseFailedJob={(tracked) =>
                triggerAssistantScenario(
                  "failed_job",
                  `${sanitizeInsarLiveContextText(tracked.job.job_id, 64)} (${sanitizeInsarLiveContextText(tracked.job.name || tracked.job.job_type, 96)})`
                )
              }
              onSendToInversion={(batchName, allJobs) => {
                setLocalJobs(allJobs);
                setSelectedInversionBatch(batchName);
                setWorkflowFamily("sbas");
                setActiveModule("03");
                setViewMode("classic_steps");
              }}
              onOpenDinsarMap={(tracked, savedPath) =>
                void handleOpenHyp3DinsarPair(savedPath, tracked.job.job_id)
              }
              openingDinsarJobId={openingDinsarJobId}
            />
          }
          pipelineState={inversionRuntime?.pipelineState ?? null}
          hasResults={Boolean(inversionRuntime?.hasResults)}
          resultMeta={inversionRuntime?.resultMeta ?? null}
          modeQuality={inversionRuntime?.modeQuality ?? null}
          workspaceDir={inversionRuntime?.workspaceDir ?? null}
          overviewPreviewDataUrl={inversionRuntime?.previewPngDataUrl ?? null}
          overviewStats={inversionRuntime?.overviewStats ?? null}
          velocityColormap={inversionRuntime?.velocityColormap ?? DEFAULT_VELOCITY_COLORMAP}
          velocityMinSpatialCoh={inversionRuntime?.velocityMinSpatialCoh ?? 0.4}
          velocityVabsOverride={inversionRuntime?.velocityVabsOverride ?? null}
          velocityStretchMode={inversionRuntime?.velocityStretchMode ?? "auto"}
          velocityVminOverride={inversionRuntime?.velocityVminOverride ?? null}
          velocityVmaxOverride={inversionRuntime?.velocityVmaxOverride ?? null}
          requestedVelocityColormap={
            pendingVelocityDisplayPatch.colormap ??
            inversionRuntime?.requestedVelocityColormap ??
            inversionRuntime?.velocityColormap
          }
          requestedVelocityStretchMode={
            pendingVelocityDisplayPatch.stretchMode ??
            (pendingVelocityDisplayPatch.vabsOverrideMmYr !== undefined
              ? pendingVelocityDisplayPatch.vabsOverrideMmYr === null
                ? "auto"
                : "symmetric"
              : inversionRuntime?.requestedVelocityStretchMode ??
                inversionRuntime?.velocityStretchMode)
          }
          requestedVelocityVabsOverride={
            pendingVelocityDisplayPatch.vabsOverrideMmYr !== undefined
              ? pendingVelocityDisplayPatch.vabsOverrideMmYr
              : inversionRuntime?.requestedVelocityVabsOverride
          }
          requestedVelocityVminOverride={
            pendingVelocityDisplayPatch.vminOverrideMmYr !== undefined
              ? pendingVelocityDisplayPatch.vminOverrideMmYr
              : inversionRuntime?.requestedVelocityVminOverride
          }
          requestedVelocityVmaxOverride={
            pendingVelocityDisplayPatch.vmaxOverrideMmYr !== undefined
              ? pendingVelocityDisplayPatch.vmaxOverrideMmYr
              : inversionRuntime?.requestedVelocityVmaxOverride
          }
          condaEnvPath={inversionRuntime?.condaEnvPath ?? null}
          referenceLat={inversionRuntime?.referenceLat ?? null}
          referenceLon={inversionRuntime?.referenceLon ?? null}
          activeVelocityFile={inversionRuntime?.activeVelocityFile ?? null}
          deformationTifPath={inversionRuntime?.deformationTifPath ?? null}
          onChangeVelocityDisplay={(patch) => {
            pendingVelocityDisplayPatchRef.current = {
              ...pendingVelocityDisplayPatchRef.current,
              ...patch,
            };
            setPendingVelocityDisplayPatch((prev) => ({ ...prev, ...patch }));
            if (velocityDisplayDebounceRef.current !== null) {
              clearTimeout(velocityDisplayDebounceRef.current);
            }
            const targetProjId = activeProjectRef.current?.manifest.project_id ?? null;
            const targetWs =
              activeProjectRef.current?.manifest.linked_mintpy_workspace_dir ?? null;
            velocityDisplayDebounceRef.current = setTimeout(() => {
              velocityDisplayDebounceRef.current = null;
              const currentProjId = activeProjectRef.current?.manifest.project_id ?? null;
              const currentWs =
                activeProjectRef.current?.manifest.linked_mintpy_workspace_dir ?? null;
              if (currentProjId !== targetProjId || currentWs !== targetWs) {
                pendingVelocityDisplayPatchRef.current = {};
                setPendingVelocityDisplayPatch({});
                return;
              }
              const merged = pendingVelocityDisplayPatchRef.current;
              pendingVelocityDisplayPatchRef.current = {};
              setPendingVelocityDisplayPatch({});
              void workbenchControllerRef.current?.updateVelocityDisplay(merged, targetWs);
            }, 250);
          }}
          logsTail={inversionRuntime?.logsTail ?? []}
          logsByStep={inversionRuntime?.logsByStep ?? []}
          stageRecords={inversionRuntime?.stageRecords ?? []}
          onDiagnoseError={(summary) =>
            triggerAssistantScenario("pipeline_error", summary)
          }
          onInterpretResults={() => triggerAssistantScenario("interpret_result")}
          onTriggerLocalQcDiagnose={() => triggerAssistantScenario("local_qc_diagnose")}
          onTriggerLocalL2Orchestrate={() => triggerAssistantScenario("local_l2_orchestrate")}
          projectRefreshNonce={projectRefreshNonce}
          onActiveProjectChange={(insp) => {
            const prevProjId = activeProjectRef.current?.manifest.project_id ?? null;
            const nextProjId = insp?.manifest.project_id ?? null;
            const prevWs =
              activeProjectRef.current?.manifest.linked_mintpy_workspace_dir ?? null;
            const nextWs = insp?.manifest.linked_mintpy_workspace_dir ?? null;
            if (prevProjId !== nextProjId || prevWs !== nextWs) {
              clearPendingVelocityDisplay();
            }
            activeProjectRef.current = insp;
            setActiveProjectId((prev) => (prev === nextProjId ? prev : nextProjId));
            const nextRoot = insp?.manifest.root_dir?.trim() || null;
            setActiveProjectRootDir((prev) => (prev === nextRoot ? prev : nextRoot));
          }}
          onRequestRunPipeline={(eff, linkedWs, linkedMid) => {
            const proj = activeProjectRef.current;
            const projectContext = proj
              ? {
                  projectId: proj.manifest.project_id,
                  recipeId: proj.manifest.active_recipe_id,
                  l2Engine: proj.manifest.active_l2_engine,
                }
              : null;
            void workbenchControllerRef.current?.runPipeline(
              eff,
              linkedWs,
              linkedMid,
              projectContext,
            );
          }}
          onRequestCancelPipeline={(linkedWs) => {
            void workbenchControllerRef.current?.cancelPipeline(linkedWs);
          }}
          onHydrateWorkspace={(ws, projectId) => {
            clearPendingVelocityDisplay();
            void workbenchControllerRef.current?.hydrateWorkspace(ws, projectId);
          }}
          onSyncEffectiveParams={(eff) => {
            workbenchControllerRef.current?.syncEffectiveParams(eff);
          }}
          onRequestImportLocalDir={() => {
            void workbenchControllerRef.current?.importLocalDir();
          }}
          onRequestVerifyStack={(stackId) => {
            void workbenchControllerRef.current?.verifyStack(stackId);
          }}
          onRequestPrepareWorkspace={(stackId) => {
            void workbenchControllerRef.current?.prepareWorkspace(stackId);
          }}
          onRequestPushToMap={
            onPushToMap
              ? async (workspaceDirOverride) => {
                  const proj = activeProjectRef.current;
                  const safeOverride =
                    typeof workspaceDirOverride === "string"
                      ? workspaceDirOverride.trim()
                      : "";
                  const targetWs =
                    safeOverride ||
                    proj?.manifest.linked_mintpy_workspace_dir?.trim() ||
                    null;
                  const ctrl = workbenchControllerRef.current;
                  if (!ctrl) return;
                  if (targetWs) {
                    const sourceKindOverride = resolveInsarMapSourceKindOverride(
                      proj?.manifest.active_l2_engine,
                    );
                    await ctrl.hydrateAndPushOverviewToMap(
                      targetWs,
                      proj?.manifest.name ?? null,
                      sourceKindOverride,
                    );
                  } else {
                    ctrl.pushOverviewToMap(proj?.manifest.name ?? null);
                  }
                }
              : undefined
          }
          onPushLocalBurstToMap={onPushToMap}
          onOpenLocalHyp3DinsarPair={(inputPath) => void handleOpenHyp3DinsarPair(inputPath)}
          openingLocalHyp3Pair={openingLocalHyp3Pair}
          activeDinsarPair={activeDinsarPair}
          onReopenActiveDinsarMap={
            activeDinsarPair && onPushToMap ? handleReopenActiveDinsarMap : undefined
          }
          workflowFamily={workflowFamily}
          onChangeWorkflowFamily={setWorkflowFamily}
        />
        </div>
      )}

      <div
        className={cn(
          "relative flex-1 min-w-0 min-h-0 flex-col overflow-hidden bg-sp-surface",
          viewMode === "classic_steps" ? "flex" : "hidden"
        )}
      >
        <InsarWorkflowStepper
          activeModule={activeModule}
          onSelectModule={(mod) => setActiveModule(mod)}
          earthdataReady={earthdataReady}
          creditsSummary={creditsSummary}
          mintpyReady={effectiveMintpyReady}
          mintpyLabel={effectiveMintpyLabel}
          probingMintpy={effectiveProbingMintpy}
          onOpenAccountSettings={onOpenAccountSettings}
          onOpenRuntimeSettings={onOpenRuntimeSettings}
          stagedCount={scenes.length}
          activePairCount={activePairCount}
          succeededJobCount={succeededJobCount}
          activeCloudJobCount={activeCloudJobCount}
          stackCount={effectiveStackCount}
          pipelineState={inversionRuntime?.pipelineState ?? null}
          hasResults={
            workflowFamily === "dinsar"
              ? Boolean(activeDinsarPair)
              : Boolean(inversionRuntime?.hasResults)
          }
          dinsarSinglePairMode={workflowFamily === "dinsar"}
        />

        <header className="h-10 shrink-0 border-b border-sp-line bg-sp-canvas/70 px-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-text-secondary shrink-0">
              {activeModule}
            </span>
            <h1 className="text-[12.5px] font-semibold text-sp-text truncate">
              {stepHeaderTitle}
            </h1>
            <span
              data-testid={viewMode === "classic_steps" ? "insar-header-beta-badge" : undefined}
              className="shrink-0 rounded-sp-sm border border-sp-accent/30 bg-sp-accent/10 px-1.5 py-0.5 text-xs font-semibold uppercase tracking-wide leading-none text-sp-accent"
            >
              {t("panels.hyp3.betaBadge")}
            </span>
            {activeModule !== "02" &&
              (bgHyp3Status.authPaused ||
                bgHyp3Status.unreadFailed > 0 ||
                bgHyp3Status.unreadSucceeded > 0 ||
                bgHyp3Status.activeCount > 0) && (
                <button
                  type="button"
                  data-testid={viewMode === "classic_steps" ? "insar-bg-hyp3-status-pill" : undefined}
                  onClick={handleOpenJobsFromStatusPill}
                  title={t("panels.hyp3.bgJobsViewAction")}
                  className={cn(
                    "inline-flex h-6 items-center gap-1.5 rounded-sp-sm border px-2 text-xs font-medium whitespace-nowrap shrink-0 cursor-pointer transition-colors",
                    bgHyp3Status.authPaused || bgHyp3Status.unreadFailed > 0
                      ? "border-sp-danger-text/30 bg-sp-danger-bg text-sp-danger-text hover:opacity-90"
                      : bgHyp3Status.unreadSucceeded > 0
                        ? "border-sp-success-text/30 bg-sp-success-bg text-sp-success-text hover:opacity-90"
                        : "border-sp-accent/30 bg-sp-accent/10 text-sp-accent hover:opacity-90",
                  )}
                >
                  <span
                    className={cn(
                      "h-1.5 w-1.5 rounded-full shrink-0",
                      bgHyp3Status.authPaused || bgHyp3Status.unreadFailed > 0
                        ? "bg-sp-danger-text"
                        : bgHyp3Status.unreadSucceeded > 0
                          ? "bg-sp-success-text"
                          : "bg-sp-accent animate-pulse",
                    )}
                    aria-hidden="true"
                  />
                  <span className="tabular-nums">
                    {bgHyp3Status.authPaused
                      ? t("panels.hyp3.bgJobsPollingPaused401")
                      : bgHyp3Status.unreadFailed > 0
                        ? t("panels.hyp3.bgJobsFailedPill", {
                            count: String(bgHyp3Status.unreadFailed),
                          })
                        : bgHyp3Status.unreadSucceeded > 0
                          ? t("panels.hyp3.bgJobsCompletedPill", {
                              count: String(bgHyp3Status.unreadSucceeded),
                            })
                          : t("panels.hyp3.bgJobsRunningPill", {
                              count: String(bgHyp3Status.activeCount),
                            })}
                  </span>
                </button>
              )}
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            <div
              role="tablist"
              aria-label={t("panels.hyp3.workflowFamilyAriaLabel")}
              data-testid="insar-classic-workflow-family-switch"
              className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 shrink-0"
            >
              <button
                type="button"
                role="tab"
                data-testid="insar-classic-family-dinsar-btn"
                aria-selected={workflowFamily === "dinsar"}
                onClick={() => setWorkflowFamily("dinsar")}
                className={cn(
                  "h-6 rounded-sp-sm px-2 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer",
                  workflowFamily === "dinsar"
                    ? "bg-sp-surface text-sp-text shadow-xs"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                {t("panels.hyp3.workflowFamilyDinsar")}
              </button>
              <button
                type="button"
                role="tab"
                data-testid="insar-classic-family-sbas-btn"
                aria-selected={workflowFamily === "sbas"}
                onClick={() => setWorkflowFamily("sbas")}
                className={cn(
                  "h-6 rounded-sp-sm px-2 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer",
                  workflowFamily === "sbas"
                    ? "bg-sp-surface text-sp-text shadow-xs"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                {t("panels.hyp3.workflowFamilySbas")}
              </button>
            </div>
            {activeModule === "01" || activeModule === "02" ? (
              <>
                <div className="w-auto min-w-[260px] shrink-0 whitespace-nowrap">
                  <SpSelect
                    value={deployment}
                    onChange={(v) => void handleDeploymentChange(v as Hyp3Deployment)}
                    options={deploymentOptions}
                    data-testid="hyp3-deployment-select"
                  />
                </div>
                <button
                  type="button"
                  data-testid="hyp3-refresh-credits-btn"
                  onClick={() => void loadAccount(deployment)}
                  disabled={loadingAccount || readiness !== "ready"}
                  aria-label={t("panels.hyp3.refreshCredits")}
                  title={t("panels.hyp3.refreshCredits")}
                  className="eo-settings-btn-secondary h-7 w-7 !px-0"
                >
                  <RefreshCw
                    className={cn("h-3.5 w-3.5", loadingAccount && "animate-spin")}
                    strokeWidth={1.75}
                  />
                </button>
                {activeModule === "01" && scenes.length > 0 && (
                  <button
                    type="button"
                    data-testid="insar-compose-toggle-right-btn"
                    onClick={handleToggleComposeRightPane}
                    title={t("panels.hyp3.toggleRightPaneLabel")}
                    aria-label={t("panels.hyp3.toggleRightPaneLabel")}
                    className="eo-settings-btn-secondary h-7 w-7 !px-0"
                  >
                    {composeRightPaneOpen ? (
                      <PanelRightClose className="h-3.5 w-3.5" strokeWidth={1.75} />
                    ) : (
                      <PanelRightOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                    )}
                  </button>
                )}
              </>
            ) : activeModule === "03" || activeModule === "04" || activeModule === "05" ? (
              <>
                {activeModule === "03" && (
                  <button
                    type="button"
                    data-testid="insar-step03-toggle-right-btn"
                    onClick={handleToggleStep03RightPane}
                    title={t("panels.hyp3.toggleRightPaneLabel")}
                    aria-label={t("panels.hyp3.toggleRightPaneLabel")}
                    className="eo-settings-btn-secondary h-7 w-7 !px-0 shrink-0"
                  >
                    {step03RightPaneOpen ? (
                      <PanelRightClose className="h-3.5 w-3.5" strokeWidth={1.75} />
                    ) : (
                      <PanelRightOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                    )}
                  </button>
                )}
                {activeModule === "04" && (
                  <button
                    type="button"
                    data-testid="insar-step04-toggle-left-btn"
                    onClick={handleToggleStep04LeftPane}
                    title={t("panels.hyp3.toggleRightPaneLabel")}
                    aria-label={t("panels.hyp3.toggleRightPaneLabel")}
                    className="eo-settings-btn-secondary h-7 w-7 !px-0 shrink-0"
                  >
                    {step04LeftPaneOpen ? (
                      <PanelLeftClose className="h-3.5 w-3.5" strokeWidth={1.75} />
                    ) : (
                      <PanelLeftOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                    )}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => setActiveModule("02")}
                  className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap shrink-0"
                >
                  <Cloud className="h-3.5 w-3.5" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.inversionManageJobsBtn")}</span>
                </button>
              </>
            ) : null}

            <button
              type="button"
              data-testid="insar-switch-to-workbench-btn"
              onClick={() => setViewMode("workbench")}
              className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap shrink-0"
            >
              <span>{t("panels.insarWorkbench.modeWorkbench")}</span>
            </button>

            <button
              type="button"
              data-testid={viewMode === "classic_steps" ? "insar-assistant-trigger" : undefined}
              data-active={assistantOpen ? "true" : undefined}
              aria-expanded={assistantOpen}
              aria-label={t("panels.hyp3.insarAssistantTriggerLabel")}
              onClick={() => setAssistantOpenDocked(!assistantOpen)}
              className={cn(
                "eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap shrink-0",
                assistantOpen && "border-sp-accent-fill bg-sp-selected text-sp-text",
              )}
            >
              <Bot className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
              <span>{t("panels.hyp3.insarAssistantTriggerLabel")}</span>
            </button>

          </div>
        </header>

        <div
          data-testid="insar-inversion-canvas"
          className={cn(
            "flex-1 min-h-0 flex-col overflow-hidden",
            activeTab === "inversion" ? "flex" : "hidden"
          )}
        >
          <InsarInversionTab
            active={activeTab === "inversion"}
            pageActive={active}
            controlledByParent={true}
            activeSubStep={activeModule as "03" | "04" | "05"}
            onSelectSubStep={(s) => setActiveModule(s)}
            onRuntimeStatusChange={setInversionRuntime}
            deployment={prefs.deployment}
            jobs={localJobs}
            defaultOutputDir={prefs.default_output_dir}
            selectedBatchName={selectedInversionBatch}
            onSelectBatchName={setSelectedInversionBatch}
            onGoToJobs={() => setActiveModule("02")}
            onOpenRuntimeSettings={onOpenRuntimeSettings}
            onOpenInsarHyp3={() => setActiveModule("01")}
            onOpenGacosRequest={onOpenGacosRequest}
            onPushToMap={onPushToMap}
            onPreviewExportOnMap={onPreviewExportOnMap}
            cfGridInspection={cfGridInspection}
            onNavigateToMap={onNavigateToMap}
            onInsarWorkspaceRootsChange={onInsarWorkspaceRootsChange}
            inspectExternalGisOverride={inspectExternalGisOverride}
            onRecommendTropoMode={() => triggerAssistantScenario("tropo_mode")}
            onDiagnosePipelineError={(summary) =>
              triggerAssistantScenario("pipeline_error", summary)
            }
            onInterpretResults={() => triggerAssistantScenario("interpret_result")}
            onStep04ParamsChange={setStep04Params}
            externalParamPatch={step04ParamPatch}
            step03RightPaneOpen={step03RightPaneOpen}
            step04LeftPaneOpen={step04LeftPaneOpen}
            workbenchControllerRef={workbenchControllerRef}
            onPipelineSettled={handlePipelineSettled}
            onStackOrWorkspaceBound={handleStackOrWorkspaceBound}
            onManifestChanged={handleManifestChanged}
            onOpenLocalHyp3DinsarPair={(inputPath) => void handleOpenHyp3DinsarPair(inputPath)}
            openingLocalHyp3Pair={openingLocalHyp3Pair}
            activeDinsarPair={activeDinsarPair}
            workflowFamily={workflowFamily}
            registeredWorkspaceRoots={registeredWorkspaceRoots}
            onReopenActiveDinsarMap={
              activeDinsarPair && onPushToMap ? handleReopenActiveDinsarMap : undefined
            }
          />
        </div>
        {activeTab === "compose" &&
          (composeView === "jobs" ? (
          <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
            <Hyp3JobsPanel
              active={
                active &&
                viewMode === "classic_steps" &&
                activeTab === "compose" &&
                composeView === "jobs"
              }
              deployment={deployment}
              hideHeader={true}
              onOpenAccountSettings={onOpenAccountSettings}
              onJobsChange={setLocalJobs}
              onAccountChange={setAccountCosts}
              onDownloadCompleted={handlePanelDownloadCompleted}
              onPollingActiveChange={setClassicJobsPolling}
              onDiagnoseFailedJob={(tracked) =>
                triggerAssistantScenario(
                  "failed_job",
                  `${sanitizeInsarLiveContextText(tracked.job.job_id, 64)} (${sanitizeInsarLiveContextText(tracked.job.name || tracked.job.job_type, 96)})`
                )
              }
              onSendToInversion={(batchName, allJobs) => {
                setLocalJobs(allJobs);
                setSelectedInversionBatch(batchName);
                setWorkflowFamily("sbas");
                setActiveModule("03");
              }}
              onOpenDinsarMap={(tracked, savedPath) =>
                void handleOpenHyp3DinsarPair(savedPath, tracked.job.job_id)
              }
              openingDinsarJobId={openingDinsarJobId}
            />
          </div>
          ) : (
          <div className="flex-1 min-h-0 flex flex-col overflow-hidden bg-sp-surface">
          {/* Compact Contextual Banners when Active */}
          {(readiness !== "ready" ||
            accountError ||
            (accountCosts && accountCosts.costs_from_server === false)) && (
            <div className="shrink-0 border-b border-sp-line bg-sp-canvas/50 px-4 py-2 space-y-1.5">
              {readiness !== "ready" && (
                <div
                  data-testid="hyp3-earthdata-missing-banner"
                  className="flex items-center justify-between gap-3 rounded-sp-sm border border-sp-line bg-sp-warning-bg px-3 py-2 text-[12px]"
                >
                  <div className="flex items-center gap-2 text-sp-warning-text min-w-0">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                    <span className="font-semibold shrink-0">
                      {t("panels.hyp3.earthdataMissingTitle")}
                    </span>
                    <span className="text-sp-text-secondary truncate">
                      {t("panels.hyp3.earthdataMissingDesc")}
                    </span>
                  </div>
                  <button
                    type="button"
                    data-testid="hyp3-open-account-settings-btn"
                    onClick={onOpenAccountSettings}
                    className="eo-settings-btn-primary h-7 px-2.5 text-[12px] shrink-0"
                  >
                    {t("panels.hyp3.openAccountSettings")}
                  </button>
                </div>
              )}

              {accountError && (
                <div className="rounded-sp-sm border border-sp-line bg-sp-danger-bg px-3 py-1.5 text-[12px] text-sp-danger-text">
                  {accountError}
                </div>
              )}

              {accountCosts && accountCosts.costs_from_server === false && (
                <div
                  data-testid="hyp3-costs-fallback-note"
                  className="flex items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-3 py-1.5 text-xs text-sp-text-secondary"
                >
                  <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-sp-warning-text" />
                  <span>{t("panels.hyp3.costsFallbackNote")}</span>
                </div>
              )}
            </div>
          )}

          {scenes.length === 0 ? (
            <div
              data-testid="hyp3-staged-empty-state"
              className="flex-1 min-h-0 overflow-y-auto flex flex-col items-center justify-center px-6 py-10"
            >
              <EmptyState
                kind="first-use"
                size="page"
                visual={<EmptyStateIcon name="layers" size={48} />}
                title={t("panels.hyp3.stagedEmptyTitle")}
                description={t("panels.hyp3.stagedEmptyDesc")}
                primaryAction={
                  onGoToWorkbench
                    ? {
                        label: t("panels.hyp3.goToWorkbenchBurstBtn"),
                        onClick: () => onGoToWorkbench("burst"),
                        testId: "hyp3-go-workbench-burst-btn",
                      }
                    : undefined
                }
                secondaryAction={
                  onGoToWorkbench
                    ? {
                        label: t("panels.hyp3.goToWorkbenchSlcBtn"),
                        onClick: () => onGoToWorkbench("slc"),
                        testId: "hyp3-go-workbench-slc-btn",
                      }
                    : undefined
                }
              />
              <div className="mt-4 flex flex-wrap items-center justify-center gap-2.5">
                {onGoToAgent && (
                  <button
                    type="button"
                    data-testid="hyp3-go-agent-select-btn"
                    onClick={onGoToAgent}
                    className="eo-settings-btn-secondary h-8"
                  >
                    <Bot className="h-3.5 w-3.5" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.goToAgentSelectBtn")}</span>
                  </button>
                )}
                {onSyncWorkbenchChecked && workbenchCheckedCount > 0 && (
                  <button
                    type="button"
                    data-testid="hyp3-sync-workbench-btn"
                    onClick={onSyncWorkbenchChecked}
                    className="eo-settings-btn-secondary h-8"
                  >
                    <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.75} />
                    <span>
                      {t("panels.hyp3.syncWorkbenchBtn", {
                        count: String(workbenchCheckedCount),
                      })}
                    </span>
                  </button>
                )}
                <button
                  type="button"
                  data-testid="hyp3-switch-to-jobs-btn"
                  onClick={() => setActiveModule("02")}
                  className="eo-settings-btn-secondary h-8"
                >
                  <Cloud className="h-3.5 w-3.5" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.composeSubviewJobs")}</span>
                </button>
                <button
                  type="button"
                  data-testid="insar-empty-import-stack-btn"
                  onClick={() => setActiveModule("03")}
                  className="eo-settings-btn-secondary h-8"
                >
                  <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.emptyImportExistingStackBtn")}</span>
                </button>
              </div>
            </div>
          ) : (
            <div className="flex-1 min-h-0 flex overflow-hidden">
              {/* Left/Center Main Canvas: Staged Strip -> Synchronized Pairing Controls & Network Plot -> Compact Pair Ledger */}
              <div className="flex-1 min-w-0 overflow-y-auto p-3.5 space-y-3">
                {/* 1. Compact Staged Scenes Strip */}
                {isTwoSceneSinglePair && (
                  <div
                    role="status"
                    data-testid="insar-step01-two-scene-dinsar-banner"
                    className="rounded-sp-md border border-sp-accent/35 bg-sp-accent/10 px-3 py-2 text-xs text-sp-text flex items-center gap-2"
                  >
                    <Info className="h-3.5 w-3.5 text-sp-accent shrink-0" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.step01TwoSceneDinsarBanner")}</span>
                  </div>
                )}

                <section
                  data-testid="hyp3-staged-scenes-card"
                  className="rounded-sp-md border border-sp-line bg-sp-card px-3 py-2.5 space-y-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-text-muted shrink-0">
                        01.1
                      </span>
                      <h2 className="text-[13px] font-semibold text-sp-text">
                        {t("panels.hyp3.stagedTitle")}
                      </h2>
                      <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-text-secondary">
                        {t("panels.hyp3.stagedCountBadge", {
                          count: String(scenes.length),
                        })}
                      </span>
                      <span className="text-xs text-sp-text-muted truncate hidden md:inline">
                        {t("panels.hyp3.selectionSummary", {
                          total: String(scenes.length),
                          eligible: String(extracted.valid.length),
                          skipped: String(extracted.skipped),
                        })}
                      </span>
                      {scenes.length > 6 && (
                        <button
                          type="button"
                          data-testid="hyp3-toggle-staged-scenes-btn"
                          onClick={() => setScenesExpanded((v) => !v)}
                          className="eo-settings-btn-secondary h-7 px-2 text-xs"
                        >
                          {scenesExpanded ? (
                            <ChevronDown className="h-3.5 w-3.5" strokeWidth={1.75} />
                          ) : (
                            <ChevronRight className="h-3.5 w-3.5" strokeWidth={1.75} />
                          )}
                          <span>
                            {scenesExpanded
                              ? t("panels.hyp3.stagedScenesToggleHide")
                              : t("panels.hyp3.stagedScenesToggleShow")}
                          </span>
                        </button>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                      {onGoToWorkbench && (
                        <button
                          type="button"
                          data-testid="hyp3-back-to-workbench-btn"
                          onClick={() => onGoToWorkbench()}
                          className="eo-settings-btn-secondary h-7 px-2 text-xs"
                        >
                          <ArrowLeft className="h-3.5 w-3.5" strokeWidth={1.75} />
                          <span>{t("panels.hyp3.backToWorkbenchAdjustBtn")}</span>
                        </button>
                      )}
                      {onSyncWorkbenchChecked && workbenchCheckedCount > 0 && (
                        <button
                          type="button"
                          data-testid="hyp3-sync-workbench-btn"
                          onClick={onSyncWorkbenchChecked}
                          className="eo-settings-btn-secondary h-7 px-2 text-xs"
                        >
                          <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.75} />
                          <span>
                            {t("panels.hyp3.syncWorkbenchBtn", {
                              count: String(workbenchCheckedCount),
                            })}
                          </span>
                        </button>
                      )}
                      {onClearStagedScenes && (
                        <button
                          type="button"
                          data-testid="hyp3-clear-staged-btn"
                          onClick={onClearStagedScenes}
                          className="eo-settings-btn-secondary h-7 px-2 text-xs text-sp-text-muted hover:text-sp-danger-text"
                        >
                          <Trash2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                          <span>{t("panels.hyp3.clearStagedBtn")}</span>
                        </button>
                      )}
                    </div>
                  </div>

                  {allMatchingSelected && (
                    <div className="text-xs text-sp-warning-text">
                      {t("panels.hyp3.allMatchingHint")}
                    </div>
                  )}

                  {(scenes.length <= 6 || scenesExpanded) && (
                    <div className="max-h-36 overflow-y-auto divide-y divide-sp-line rounded-sp-sm border border-sp-line bg-sp-surface">
                      {scenes.map((scene) => {
                        const candidate = extractHyp3CandidateFromScene(scene);
                        const label =
                          candidate?.granuleId ??
                          scene.file_name ??
                          scene.product_id ??
                          scene.scene_id;
                        return (
                          <div
                            key={scene.scene_id}
                            className="flex items-center justify-between gap-2 px-2.5 py-1.5 text-[12px]"
                          >
                            <div className="min-w-0 flex-1 flex items-center gap-2">
                              <span className="truncate font-mono text-xs font-semibold text-sp-text">
                                {label}
                              </span>
                              <span className="shrink-0 font-mono text-xs text-sp-text-muted tabular-nums">
                                {candidate?.dateKey ??
                                  scene.acquisition_datetime?.slice(0, 10) ??
                                  "-"}
                                {candidate?.relativeOrbit !== null &&
                                candidate?.relativeOrbit !== undefined
                                  ? ` · P${candidate.relativeOrbit}`
                                  : ""}
                                {candidate?.burstSubswath ? ` · ${candidate.burstSubswath}` : ""}
                              </span>
                            </div>
                            {onRemoveStagedScene && (
                              <button
                                type="button"
                                onClick={() => onRemoveStagedScene(scene.scene_id)}
                                aria-label={t("panels.hyp3.removeStagedSceneLabel", {
                                  name: label,
                                })}
                                title={t("panels.hyp3.removeStagedSceneLabel", {
                                  name: label,
                                })}
                                className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-danger-text cursor-pointer"
                              >
                                <X className="h-3.5 w-3.5" />
                              </button>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}

                  {(groupReport.groups.length > 0 || groupReport.exclusions.length > 0) && (
                    <div
                      data-testid="hyp3-group-summary"
                      className="border-t border-sp-line pt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs"
                    >
                      {groupReport.groups.map((grp) => (
                        <span
                          key={grp.groupKey}
                          className="font-mono text-sp-text-secondary tabular-nums"
                        >
                          {t("panels.hyp3.groupSummaryRow", {
                            label: grp.label,
                            count: String(grp.count),
                            dateStart: grp.dateStart,
                            dateEnd: grp.dateEnd,
                          })}
                          {grp.spanDays !== null ? ` (${grp.spanDays}d)` : ""}
                        </span>
                      ))}
                      {groupReport.exclusions.length > 0 && (
                        <span className="text-sp-warning-text">
                          {t("panels.hyp3.excludedTitle", {
                            count: String(groupReport.exclusions.length),
                          })}
                        </span>
                      )}
                    </div>
                  )}
                </section>

                {/* 2. Synchronized Pairing Toolbar + Network Plot + Compact Pair Table */}
                {jobType !== "RTC_GAMMA" && (
                  <section className="space-y-3">
                    <div className="rounded-sp-md border border-sp-line bg-sp-card p-3 space-y-2.5">
                      <div className="flex items-center gap-2 border-b border-sp-line pb-2">
                        <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-text-muted shrink-0">
                          01.2
                        </span>
                        <span className="text-[12.5px] font-semibold text-sp-text">
                          {t("panels.hyp3.pairingModeLabel")}
                        </span>
                      </div>
                      <div
                        className={cn(
                          "grid grid-cols-1 gap-2.5",
                          pairingMode !== "manual" ? "sm:grid-cols-3" : "sm:grid-cols-1"
                        )}
                      >
                        <div className="space-y-1">
                          <div className="flex items-center justify-between gap-2">
                            <label className="text-[12px] font-medium text-sp-text-secondary">
                              {t("panels.hyp3.pairingModeLabel")}
                            </label>
                            <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintPairingStrategy")}</span>
                          </div>
                          <SpSelect
                            value={pairingMode}
                            onChange={(v) => {
                              setPairingMode(v as PairingMode);
                              setExcludedPairIds(new Set());
                            }}
                            options={pairingOptions}
                            data-testid="hyp3-pairing-mode-select"
                          />
                        </div>

                        {pairingMode !== "manual" && (
                          <>
                            <div className="space-y-1">
                              <div className="flex items-center justify-between gap-2">
                                <label
                                  htmlFor="hyp3-max-temporal-days"
                                  className="text-[12px] font-medium text-sp-text-secondary"
                                >
                                  {t("panels.hyp3.maxTemporalBaselineLabel")}
                                </label>
                                <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintDaysUnlimited")}</span>
                              </div>
                              <input
                                id="hyp3-max-temporal-days"
                                data-testid="hyp3-max-temporal-days"
                                type="number"
                                min={0}
                                step={6}
                                value={maxTemporalDaysText}
                                onChange={(e) => setMaxTemporalDaysText(e.target.value)}
                                title={t("panels.hyp3.maxTemporalBaselineUnlimitedHint")}
                                className="eo-settings-input h-8 w-full font-mono text-[12px] tabular-nums"
                              />
                            </div>

                            <div className="space-y-1">
                              <div className="flex items-center justify-between gap-2">
                                <label
                                  htmlFor="hyp3-max-bperp-m"
                                  className="text-[12px] font-medium text-sp-text-secondary"
                                >
                                  {t("panels.hyp3.maxPerpBaselineLabel")}
                                </label>
                                <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintMetersUnlimited")}</span>
                              </div>
                              <input
                                id="hyp3-max-bperp-m"
                                data-testid="hyp3-max-bperp-m"
                                type="number"
                                min={0}
                                step={20}
                                value={maxPerpBaselineText}
                                onChange={(e) => setMaxPerpBaselineText(e.target.value)}
                                title={t("panels.hyp3.maxPerpBaselineUnlimitedHint")}
                                className="eo-settings-input h-8 w-full font-mono text-[12px] tabular-nums"
                              />
                            </div>
                          </>
                        )}
                      </div>

                      {pairingMode === "single_ref" && (
                        <div className="space-y-1">
                          <label className="block text-[12px] font-medium text-sp-text-secondary">
                            {t("panels.hyp3.referenceSceneLabel")}
                          </label>
                          <SpSelect
                            value={referenceGranuleId}
                            onChange={handleSelectReferenceGranule}
                            options={activeInsarCandidates.map((c) => ({
                              value: c.granuleId,
                              label: c.label,
                            }))}
                          />
                        </div>
                      )}

                      {temporalFilteredCount > 0 && pairingMode !== "manual" && (
                        <div
                          data-testid="hyp3-temporal-filtered-hint"
                          className="flex items-center gap-2 rounded-sp-sm bg-sp-warning-bg px-2.5 py-1.5 text-xs text-sp-warning-text"
                        >
                          <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                          <span>
                            {t("panels.hyp3.temporalFilteredHint", {
                              count: String(temporalFilteredCount),
                            })}
                          </span>
                        </div>
                      )}

                      {perpFilteredCount > 0 && pairingMode !== "manual" && (
                        <div
                          data-testid="hyp3-perp-filtered-hint"
                          className="flex items-center gap-2 rounded-sp-sm bg-sp-warning-bg px-2.5 py-1.5 text-xs text-sp-warning-text"
                        >
                          <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                          <span>
                            {t("panels.hyp3.perpFilteredHint", {
                              count: String(perpFilteredCount),
                            })}
                          </span>
                        </div>
                      )}

                      {pairingMode === "manual" && jobType !== "INSAR_ISCE_MULTI_BURST" && (
                        <div className="grid grid-cols-1 gap-2 sm:grid-cols-[1fr_1fr_auto] items-end">
                          <div className="space-y-1">
                            <span className="text-xs text-sp-text-muted">
                              {t("panels.hyp3.addPairRefLabel")}
                            </span>
                            <SpSelect
                              value={manualRefId}
                              onChange={setManualRefId}
                              options={activeInsarCandidates.map((c) => ({
                                value: c.granuleId,
                                label: c.label,
                              }))}
                            />
                          </div>
                          <div className="space-y-1">
                            <span className="text-xs text-sp-text-muted">
                              {t("panels.hyp3.addPairSecLabel")}
                            </span>
                            <SpSelect
                              value={manualSecId}
                              onChange={setManualSecId}
                              options={activeInsarCandidates.map((c) => ({
                                value: c.granuleId,
                                label: c.label,
                              }))}
                            />
                          </div>
                          <button
                            type="button"
                            data-testid="hyp3-add-pair-btn"
                            onClick={handleAddManualPair}
                            className="eo-settings-btn-secondary h-8"
                          >
                            <Plus className="h-3.5 w-3.5" />
                            <span>{t("panels.hyp3.addPairBtn")}</span>
                          </button>
                        </div>
                      )}
                    </div>

                    {/* Phase 3 Step 01 View Switcher: Baseline Network Plot | Embedded MapLibre Footprints */}
                    <div className="flex items-center justify-between gap-2">
                      <div
                        role="tablist"
                        aria-label={t("panels.hyp3.step01ViewNetwork")}
                        className="eo-segmented-track"
                      >
                        <button
                          type="button"
                          role="tab"
                          aria-selected={step01VisualMode === "network"}
                          data-active={step01VisualMode === "network"}
                          data-testid="insar-step01-view-network-btn"
                          onClick={() => setStep01VisualMode("network")}
                          className="eo-segmented-pill whitespace-nowrap"
                        >
                          {t("panels.hyp3.step01ViewNetwork")}
                        </button>
                        <button
                          type="button"
                          role="tab"
                          aria-selected={step01VisualMode === "map"}
                          data-active={step01VisualMode === "map"}
                          data-testid="insar-step01-view-map-btn"
                          onClick={() => setStep01VisualMode("map")}
                          className="eo-segmented-pill whitespace-nowrap"
                        >
                          {t("panels.hyp3.step01ViewMap")}
                        </button>
                      </div>
                    </div>

                    {step01VisualMode === "map" ? (
                      <InsarMapPreview
                        active={active && activeTab === "compose" && composeView === "plan"}
                        testId="insar-step01-map-preview"
                        className="h-[320px]"
                        scenes={scenes}
                      />
                    ) : baselineNetwork ? (
                      <InsarBaselineNetworkChart
                        network={baselineNetwork}
                        secondaryNetwork={secondaryBaselineNetwork}
                        secondaryStack={secondaryStack}
                        stacks={trackStacks}
                        selectedStackKey={activeStack?.stackKey ?? null}
                        onSelectStack={setSelectedStackKey}
                        viewMode={baselineViewMode}
                        onViewModeChange={setBaselineViewMode}
                        baselinesLoading={baselinesLoading}
                        baselinesError={baselinesError}
                        onRetryBaselines={() => setBaselineRetryNonce((n) => n + 1)}
                        onSelectReferenceDate={handleSelectReferenceDate}
                        onSelectSecondaryReferenceDate={handleSelectSecondaryReferenceDate}
                        coherenceLoaded={Boolean(
                          activeStack && coherenceByStack[activeStack.stackKey]
                        )}
                        coherenceThreshold={coherenceThreshold}
                        coherenceTableText={activeCoherenceText}
                        coherenceTableText2={secondaryCoherenceText}
                        onImportCoherenceText={handleImportCoherenceText}
                        onClearCoherence={handleClearCoherence}
                        onCoherenceThresholdChange={setCoherenceThresholdText}
                        coherenceThresholdText={coherenceThresholdText}
                        jobName={jobName}
                        jobType={jobType}
                        maxTemporalDays={maxTemporalDays}
                        maxPerpBaselineM={maxPerpBaselineM}
                        onTogglePairExclude={handleTogglePairExclude}
                        onTogglePairIds={handleTogglePairIds}
                        onDiagnoseNetwork={() => triggerAssistantScenario("network")}
                      />
                    ) : null}

                    {/* Compact Monospace Interferogram Pair Manifest */}
                    <div className="rounded-sp-md border border-sp-line bg-sp-surface overflow-hidden">
                      <div className="bg-sp-canvas px-3 py-1.5 border-b border-sp-line flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2 min-w-0">
                          <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-text-muted shrink-0">
                            01.3
                          </span>
                          <span className="text-[12px] font-semibold text-sp-text-secondary">
                            {t("panels.hyp3.pairCountLabel", {
                              count: String(
                                jobType === "INSAR_ISCE_MULTI_BURST"
                                  ? activeMultiBurstPairs.length
                                  : activePairs.length
                              ),
                            })}
                          </span>
                        </div>
                      </div>

                      {jobType === "INSAR_ISCE_MULTI_BURST" ? (
                        activeMultiBurstPairs.length === 0 ? (
                          <p className="px-3 py-2 text-xs text-sp-text-muted">
                            {t("panels.hyp3.emptyPairsHint")}
                          </p>
                        ) : (
                          <div className="max-h-40 overflow-y-auto divide-y divide-sp-line">
                            {activeMultiBurstPairs.map((mb) => (
                              <div
                                key={mb.id}
                                className="flex items-center justify-between gap-2 px-3 py-1.5 font-mono text-xs hover:bg-sp-hover/60"
                              >
                                <span className="truncate tabular-nums">
                                  {mb.referenceDate} → {mb.secondaryDate} · {mb.referenceIds.length} bursts
                                  {mb.temporalDays !== null ? ` · ${mb.temporalDays}d` : ""}
                                </span>
                                <button
                                  type="button"
                                  onClick={() =>
                                    setExcludedPairIds((prev) => new Set(prev).add(mb.id))
                                  }
                                  className="text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                                >
                                  <Trash2 className="h-3.5 w-3.5" />
                                </button>
                              </div>
                            ))}
                          </div>
                        )
                      ) : activePairs.length === 0 ? (
                        <p className="px-3 py-2 text-xs text-sp-text-muted">
                          {t("panels.hyp3.emptyPairsHint")}
                        </p>
                      ) : (
                        <div className="max-h-40 overflow-y-auto divide-y divide-sp-line">
                          {activePairs.map((p) => (
                            <div
                              key={p.id}
                              className="flex items-center justify-between gap-2 px-3 py-1.5 font-mono text-xs hover:bg-sp-hover/60"
                            >
                              <span className="truncate tabular-nums">
                                {p.reference.dateKey} → {p.secondary.dateKey}
                                {p.temporalDays !== null ? ` · ${p.temporalDays}d` : ""}
                              </span>
                              <button
                                type="button"
                                onClick={() => {
                                  if (pairingMode === "manual") {
                                    setManualPairs((prev) =>
                                      prev.filter((item) => item.id !== p.id)
                                    );
                                  } else {
                                    setExcludedPairIds((prev) => new Set(prev).add(p.id));
                                  }
                                }}
                                className="text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  </section>
                )}
              </div>

              {/* Right Docked Parameter & Sticky Budget/Submit Inspector */}
              {composeRightPaneOpen && (
                <aside
                  data-testid="insar-compose-right-pane"
                  className="w-[316px] xl:w-[336px] shrink-0 border-l border-sp-line bg-sp-canvas flex flex-col min-h-0"
                >
                  <div className="flex-1 min-h-0 overflow-y-auto p-3.5 space-y-3">
                    {/* Engine + Job Type + Batch Name (GeoLibre label + type hint style) */}
                    <div className="space-y-2.5">
                      <div className="space-y-1">
                        <div className="flex items-center justify-between gap-2">
                          <label className="text-[12px] font-medium text-sp-text-secondary">
                            {t("panels.hyp3.engineLabel")}
                          </label>
                          <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintCloudEngine")}</span>
                        </div>
                        <SpSelect
                          value="hyp3"
                          onChange={() => {}}
                          options={engineOptions}
                          data-testid="insar-engine-select"
                        />
                      </div>

                      <div className="space-y-1">
                        <div className="flex items-center justify-between gap-2">
                          <label className="text-[12px] font-medium text-sp-text-secondary">
                            {t("panels.hyp3.jobTypeLabel")}
                          </label>
                          <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintProcessingType")}</span>
                        </div>
                        <SpSelect
                          value={jobType}
                          onChange={(v) => {
                            setJobType(v as JobTypeOption);
                            setValidateBanner(null);
                            setSubmitError(null);
                            insarErrorCodeRef.current.submit = null;
                          }}
                          options={jobTypeOptions}
                          data-testid="hyp3-job-type-select"
                        />
                      </div>

                      <div className="space-y-1">
                        <div className="flex items-center justify-between gap-2">
                          <label
                            htmlFor="hyp3-job-name-input"
                            className="text-[12px] font-medium text-sp-text-secondary"
                          >
                            {t("panels.hyp3.jobNameLabel")}
                          </label>
                          <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintBatchTag")}</span>
                        </div>
                        <input
                          id="hyp3-job-name-input"
                          data-testid="hyp3-job-name-input"
                          type="text"
                          list="hyp3-compose-project-suggestions"
                          value={jobName}
                          onChange={(e) => setJobName(e.target.value)}
                          placeholder={t("panels.hyp3.jobNamePlaceholder")}
                          autoCapitalize="none"
                          autoCorrect="off"
                          spellCheck={false}
                          className="eo-settings-input h-8 w-full font-mono text-[12px]"
                        />
                        {(accountCosts?.user.job_names?.length ?? 0) > 0 && (
                          <datalist id="hyp3-compose-project-suggestions">
                            {accountCosts?.user.job_names?.map((name) => (
                              <option key={name} value={name} />
                            ))}
                          </datalist>
                        )}
                      </div>
                    </div>

                    {showBurstTip && (
                      <div
                        data-testid="hyp3-burst-priority-tip"
                        className="flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2.5 py-2 text-xs text-sp-warning-text"
                      >
                        <Info className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                        <span>
                          {t("panels.hyp3.burstPriorityTip", {
                            burstCost: String(effectiveCosts.insar_isce_burst_cost ?? 1),
                          })}
                        </span>
                      </div>
                    )}

                    {/* Processing Parameters */}
                    <div className="space-y-2.5 border-t border-sp-line pt-3">
                      <div className="text-[12px] font-semibold text-sp-text">
                        {t("panels.hyp3.paramsTitle")}
                      </div>

                      {jobType === "RTC_GAMMA" && (
                        <div className="space-y-2.5">
                          <div className="space-y-1">
                            <div className="flex items-center justify-between gap-2">
                              <span className="text-[12px] text-sp-text-secondary">
                                {t("panels.hyp3.resolutionLabel")}
                              </span>
                              <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintMetersCredits")}</span>
                            </div>
                            <SpSelect
                              value={String(rtcResolution)}
                              onChange={(v) => setRtcResolution(Number(v) as 30 | 20 | 10)}
                              options={[
                                {
                                  value: "30",
                                  label: `30 m (${effectiveCosts.rtc_gamma_by_resolution["30"] ?? 5} cr)`,
                                },
                                {
                                  value: "20",
                                  label: `20 m (${effectiveCosts.rtc_gamma_by_resolution["20"] ?? 15} cr)`,
                                },
                                {
                                  value: "10",
                                  label: `10 m (${effectiveCosts.rtc_gamma_by_resolution["10"] ?? 60} cr)`,
                                },
                              ]}
                              data-testid="hyp3-rtc-resolution-select"
                            />
                          </div>

                          <div className="grid grid-cols-2 gap-2">
                            <div className="space-y-1">
                              <span className="text-[12px] text-sp-text-secondary">
                                {t("panels.hyp3.radiometryLabel")}
                              </span>
                              <SpSelect
                                value={rtcRadiometry}
                                onChange={(v) => setRtcRadiometry(v as "gamma0" | "sigma0")}
                                options={[
                                  { value: "gamma0", label: "gamma0" },
                                  { value: "sigma0", label: "sigma0" },
                                ]}
                              />
                            </div>
                            <div className="space-y-1">
                              <span className="text-[12px] text-sp-text-secondary">
                                {t("panels.hyp3.scaleLabel")}
                              </span>
                              <SpSelect
                                value={rtcScale}
                                onChange={(v) =>
                                  setRtcScale(v as "power" | "decibel" | "amplitude")
                                }
                                options={[
                                  { value: "power", label: "power" },
                                  { value: "decibel", label: "decibel" },
                                  { value: "amplitude", label: "amplitude" },
                                ]}
                              />
                            </div>
                          </div>

                          <details className="text-[12px] text-sp-text-secondary">
                            <summary className="cursor-pointer font-semibold select-none">
                              {t("panels.hyp3.advancedParamsSummary")}
                            </summary>
                            <div className="mt-2 grid grid-cols-2 gap-1.5">
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={rtcSpeckleFilter}
                                  onChange={(e) => setRtcSpeckleFilter(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.speckleFilterLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={rtcDemMatching}
                                  onChange={(e) => setRtcDemMatching(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.demMatchingLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={rtcIncludeDem}
                                  onChange={(e) => setRtcIncludeDem(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeDemLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={rtcIncludeIncMap}
                                  onChange={(e) => setRtcIncludeIncMap(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeIncMapLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={rtcIncludeScattering}
                                  onChange={(e) => setRtcIncludeScattering(e.target.checked)}
                                />
                                <span>scattering_area</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={rtcIncludeRgb}
                                  onChange={(e) => setRtcIncludeRgb(e.target.checked)}
                                />
                                <span>RGB</span>
                              </label>
                            </div>
                          </details>
                        </div>
                      )}

                      {jobType === "INSAR_GAMMA" && (
                        <div className="space-y-2.5">
                          <div className="space-y-2.5">
                            <div className="space-y-1">
                              <div className="flex items-center justify-between gap-2">
                                <span className="text-[12px] text-sp-text-secondary whitespace-nowrap">
                                  {t("panels.hyp3.looksLabel")}
                                </span>
                                <span className="text-xs text-sp-text-muted whitespace-nowrap tabular-nums">
                                  {t("panels.hyp3.hintLooksResolution")}
                                </span>
                              </div>
                              <SpSelect
                                value={insarLooks}
                                onChange={(v) => setInsarLooks(v as "20x4" | "10x2")}
                                options={[
                                  {
                                    value: "20x4",
                                    label: `20x4 (${effectiveCosts.insar_gamma_by_looks["20x4"] ?? 10} cr)`,
                                  },
                                  {
                                    value: "10x2",
                                    label: `10x2 (${effectiveCosts.insar_gamma_by_looks["10x2"] ?? 15} cr)`,
                                  },
                                ]}
                                data-testid="hyp3-insar-looks-select"
                              />
                            </div>
                            <div className="space-y-1">
                              <div className="flex items-center justify-between gap-2">
                                <label
                                  htmlFor="hyp3-phase-filter-input"
                                  className="text-[12px] text-sp-text-secondary whitespace-nowrap"
                                >
                                  {t("panels.hyp3.phaseFilterLabel")}
                                </label>
                                <span className="text-xs text-sp-text-muted whitespace-nowrap tabular-nums">
                                  {t("panels.hyp3.hintUnitRange")}
                                </span>
                              </div>
                              <input
                                id="hyp3-phase-filter-input"
                                type="number"
                                min={0}
                                max={1}
                                step={0.1}
                                value={insarPhaseFilter}
                                onChange={(e) => setInsarPhaseFilter(e.target.value)}
                                className="eo-settings-input h-8 w-full font-mono text-[12px] tabular-nums"
                              />
                            </div>
                          </div>

                          <button
                            type="button"
                            data-testid="hyp3-mintpy-preset-btn"
                            onClick={handleApplyMintpyPreset}
                            className="eo-settings-btn-secondary h-7 w-full text-xs"
                          >
                            <span>{t("panels.hyp3.mintpyPresetBtn")}</span>
                          </button>

                          {activePairs.length > 1 && (
                            <label className="flex items-center gap-2 text-[12px] text-sp-text-secondary cursor-pointer">
                              <input
                                type="checkbox"
                                checked={firstPairOnlyAncillary}
                                onChange={(e) => setFirstPairOnlyAncillary(e.target.checked)}
                              />
                              <span>{t("panels.hyp3.firstPairOnlyAncillary")}</span>
                            </label>
                          )}

                          <details className="text-[12px] text-sp-text-secondary">
                            <summary className="cursor-pointer font-semibold select-none">
                              {t("panels.hyp3.advancedParamsSummary")}
                            </summary>
                            <div className="mt-2 grid grid-cols-2 gap-1.5">
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={insarIncludeDem}
                                  onChange={(e) => setInsarIncludeDem(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeDemLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={insarIncludeIncMap}
                                  onChange={(e) => setInsarIncludeIncMap(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeIncMapLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={insarIncludeLookVectors}
                                  onChange={(e) => setInsarIncludeLookVectors(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeLookVectorsLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={insarIncludeDisplacement}
                                  onChange={(e) => setInsarIncludeDisplacement(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeDisplacementLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={insarIncludeWrappedPhase}
                                  onChange={(e) => setInsarIncludeWrappedPhase(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.includeWrappedPhaseLabel")}</span>
                              </label>
                              <label className="flex items-center gap-2 cursor-pointer">
                                <input
                                  type="checkbox"
                                  checked={insarWaterMask}
                                  onChange={(e) => setInsarWaterMask(e.target.checked)}
                                />
                                <span>{t("panels.hyp3.waterMaskLabel")}</span>
                              </label>
                            </div>
                          </details>
                        </div>
                      )}

                      {(jobType === "INSAR_ISCE_BURST" ||
                        jobType === "INSAR_ISCE_MULTI_BURST") && (
                        <div className="space-y-2">
                          <div className="space-y-1">
                            <div className="flex items-center justify-between gap-2">
                              <span className="text-[12px] text-sp-text-secondary">
                                {t("panels.hyp3.looksLabel")}
                              </span>
                              <span className="text-xs text-sp-text-muted">{t("panels.hyp3.hintLooksGrid")}</span>
                            </div>
                            <SpSelect
                              value={burstLooks}
                              onChange={(v) => setBurstLooks(v as "20x4" | "10x2" | "5x1")}
                              options={[
                                { value: "20x4", label: "20x4 (20m)" },
                                { value: "10x2", label: "10x2 (10m)" },
                                { value: "5x1", label: "5x1 (5m)" },
                              ]}
                              data-testid="hyp3-burst-looks-select"
                            />
                          </div>
                          <label className="flex items-center gap-2 text-[12px] text-sp-text-secondary cursor-pointer">
                            <input
                              type="checkbox"
                              checked={burstWaterMask}
                              onChange={(e) => setBurstWaterMask(e.target.checked)}
                            />
                            <span>{t("panels.hyp3.waterMaskLabel")}</span>
                          </label>
                        </div>
                      )}
                    </div>
                  </div>

                  {/* Sticky Preflight Summary & Submit Footer */}
                  <div className="shrink-0 border-t border-sp-line bg-sp-surface p-3 space-y-2">
                    <div
                      data-testid="hyp3-preflight-summary"
                      className="grid grid-cols-3 gap-1.5 rounded-sp-sm border border-sp-line bg-sp-canvas p-1.5 text-center"
                    >
                      <div>
                        <div className="text-xs text-sp-text-muted">
                          {t("panels.hyp3.preflightPairsLabel")}
                        </div>
                        <div className="font-mono text-[13px] font-bold text-sp-text tabular-nums">
                          {builtJobs.length}
                        </div>
                      </div>
                      <div>
                        <div className="text-xs text-sp-text-muted">
                          {t("panels.hyp3.preflightCreditsLabel")}
                        </div>
                        <div
                          className={cn(
                            "font-mono text-[13px] font-bold tabular-nums",
                            insufficientCredits ? "text-sp-danger-text" : "text-sp-text"
                          )}
                        >
                          {estimatedCredits}
                        </div>
                      </div>
                      <div>
                        <div className="text-xs text-sp-text-muted">
                          {t("panels.hyp3.preflightNetworkLabel")}
                        </div>
                        <div
                          className={cn(
                            "text-xs font-semibold tabular-nums truncate",
                            jobType === "RTC_GAMMA" || !baselineNetwork
                              ? "text-sp-text-muted"
                              : baselineNetwork.componentCount <= 1
                              ? "text-sp-success-text"
                              : "text-sp-warning-text"
                          )}
                        >
                          {jobType === "RTC_GAMMA" || !baselineNetwork
                            ? "—"
                            : baselineNetwork.componentCount <= 1
                            ? t("panels.hyp3.preflightConnected")
                            : t("panels.hyp3.preflightDisconnected", {
                                count: String(baselineNetwork.componentCount),
                              })}
                        </div>
                      </div>
                    </div>

                    <div
                      data-testid="hyp3-cost-estimate-bar"
                      className="flex items-center justify-between gap-2 text-[12px] font-semibold text-sp-text tabular-nums"
                    >
                      <span>
                        {t("panels.hyp3.costEstimateBar", {
                          cost: String(estimatedCredits),
                          count: String(builtJobs.length),
                        })}
                      </span>
                    </div>

                    {insufficientCredits && (
                      <div
                        data-testid="hyp3-insufficient-credits-alert"
                        className="flex items-center gap-2 rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
                      >
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                        <span>
                          {t("panels.hyp3.insufficientCreditsError", {
                            remaining: String(remainingCredits ?? 0),
                            cost: String(estimatedCredits),
                          })}
                        </span>
                      </div>
                    )}

                    {validateBanner && (
                      <div
                        data-testid="hyp3-validate-success-banner"
                        className="flex items-center gap-2 rounded-sp-sm bg-sp-success-bg px-2.5 py-1.5 text-xs text-sp-success-text"
                      >
                        <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
                        <span>{validateBanner}</span>
                      </div>
                    )}

                    {submitError && (
                      <div
                        data-testid="hyp3-submit-error-banner"
                        className="flex items-center gap-2 rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
                      >
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                        <span>{submitError}</span>
                      </div>
                    )}

                    <div className="grid grid-cols-2 gap-1.5">
                      <button
                        type="button"
                        data-testid="hyp3-validate-only-btn"
                        disabled={!canRunActions}
                        onClick={() => void handleValidateOnly()}
                        className="eo-settings-btn-secondary h-8 text-[12px] disabled:opacity-45"
                      >
                        {validating
                          ? t("panels.hyp3.validatingBtn")
                          : t("panels.hyp3.validateOnlyBtn")}
                      </button>
                      <button
                        type="button"
                        data-testid="hyp3-submit-jobs-btn"
                        disabled={!canRunActions || insufficientCredits}
                        onClick={() => void handleSubmit()}
                        className="eo-settings-btn-primary h-8 text-[12px] disabled:opacity-45"
                      >
                        {submitting
                          ? t("panels.hyp3.submittingBtn")
                          : t("panels.hyp3.submitBtn")}
                      </button>
                    </div>

                    <p className="text-xs text-sp-text-muted leading-snug">
                      {t("panels.hyp3.irreversibleWarning")}
                    </p>
                  </div>
                </aside>
              )}
            </div>
          )}

          {/* Clean scientific status summary */}
          <footer
            data-testid="insar-compose-status-bar"
            className="h-7 shrink-0 border-t border-sp-line bg-sp-canvas px-3 flex items-center justify-between gap-3 text-xs text-sp-text-secondary"
          >
            <div className="flex items-center gap-3 min-w-0 truncate">
              <span>
                {t("panels.hyp3.statusSummaryStagedPairs", {
                  scenes: String(scenes.length),
                  pairs: String(builtJobs.length),
                })}
              </span>
              <span>
                {t("panels.hyp3.statusSummaryCredits", {
                  credits: String(estimatedCredits),
                })}
              </span>
              {baselineNetwork && jobType !== "RTC_GAMMA" && (
                <span>
                  {baselineNetwork.componentCount <= 1
                    ? t("panels.hyp3.baselineConnected")
                    : t("panels.hyp3.baselineDisconnected", {
                        components: String(baselineNetwork.componentCount),
                      })}
                </span>
              )}
            </div>
            {composeDiagnosticCount > 0 ? (
              <details data-testid="insar-compose-diagnostics-details" className="shrink-0 relative">
                <summary className="cursor-pointer font-semibold text-sp-warning-text select-none">
                  {t("panels.hyp3.statusBarDiagCount", {
                    count: String(composeDiagnosticCount),
                  })}
                </summary>
                <div className="absolute right-0 bottom-6 z-20 w-56 rounded-sp-sm border border-sp-line bg-sp-surface p-2 space-y-1 text-xs text-sp-text-secondary shadow-overlay tabular-nums">
                  <div>
                    {t("panels.hyp3.statusSummaryStagedPairs", {
                      scenes: String(scenes.length),
                      pairs: String(builtJobs.length),
                    })}
                  </div>
                  <div>
                    {t("panels.hyp3.statusSummaryCredits", {
                      credits: String(estimatedCredits),
                    })}
                  </div>
                  <div>
                    {t("panels.hyp3.statusBarDiagCount", {
                      count: String(composeDiagnosticCount),
                    })}
                  </div>
                </div>
              </details>
            ) : (
              <span className="shrink-0 text-sp-text-muted">{t("panels.hyp3.statusSummaryReady")}</span>
            )}
          </footer>
          </div>
          ))}
      </div>
      </div>

      <InsarAssistantDrawer
        open={assistantOpen}
        onClose={() => setAssistantOpenDocked(false)}
        insarContext={assistantInsarContext}
        currentParams={currentAssistantParams}
        workflowFamily={workflowFamily}
        onApplyParamSuggestions={handleApplyParamSuggestions}
        pendingPromptRequest={pendingAssistantPrompt}
        onPendingPromptHandled={() => setPendingAssistantPrompt(null)}
        onOpenModelSettings={onOpenModelSettings}
        onOpenFullAgent={onOpenFullAgent}
        bridgeOverride={assistantBridgeOverride ?? undefined}
      />
    </div>
  );
}
