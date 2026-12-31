import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, FolderOpen, FolderPlus, Layers, Loader2 } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { isTauriDesktopHost, pickDirectory, pickOpenFile, type SceneRow } from "@/lib/bridge";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import type { IfgStackSummary } from "@/shell/api/ifgManifest";
import {
  classifyLocalSbasInputFamily,
  computePipelineNodeStaleSet,
  createInsarProject,
  hasInsarProjectTestAdapterForTests,
  insarCancelLocalSbasStack,
  insarPreflightLocalBurstIfg,
  insarPreflightLocalSbasStack,
  insarRunLocalBurstIfg,
  insarRunLocalSbasStack,
  inspectInsarProject,
  isCompleteLocalSbasEpoch,
  isCompleteSbasEpochOrNisarH5,
  listInsarProjects,
  normalizeSbasInputsForBackend,
  openInsarProject,
  openInsarProjectDir,
  subscribeLocalBurstProgress,
  subscribeLocalSbasProgress,
  subscribeInsarProjectUpdated,
  subscribeInsarMapOverlayReady,
  updateInsarProjectRecipe,
  type InsarAssetNode,
  type InsarL2EngineKind,
  type InsarProjectCreateRequest,
  type InsarProjectIndexEntry,
  type InsarProjectInspection,
  type InsarSopRecipeId,
  type LocalBurstPairInputs,
  type LocalBurstPreflightResponse,
  type LocalSbasPreflightResponse,
  type LocalSbasStackInputs,
  type SbasNetworkPlan,
  type StageQcReport,
  type StageQcStatus,
} from "@/shell/api/insarProject";
import type { InsarBaselineNetwork } from "@/lib/insarBaselinePlot";
import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import {
  inferInsarWorkflowFamily,
  InsarWorkbenchTopbar,
  type InsarWorkbenchBackgroundJobStatus,
  type InsarWorkflowFamily,
} from "./InsarWorkbenchTopbar";
import type { Hyp3DinsarPairResult } from "@/shell/api/insarDinsar";
import { InsarAssetExplorer } from "./InsarAssetExplorer";
import { InsarStructuredPipeline } from "./InsarStructuredPipeline";
import { InsarNodeInspector } from "./InsarNodeInspector";
import { InsarSyncedViewport, type InsarVelocityDisplayPatch } from "./InsarSyncedViewport";
import {
  formatBytesCompact,
  registerRemotePullbackLayer,
  type RemotePullbackLandReceipt,
} from "@/shell/api/remoteCompute";
import type { InsarVelocityColormap } from "@/lib/insarMintpyPlot";
import {
  buildInsarMapOverlayFromLocalBurst,
  type InsarMapOverlayLayer,
} from "@/lib/insarMapOverlay";
import {
  cancelNisarGslcJob,
  hasNisarGslcTestTransportForTests,
  isNisarGslcH5Path,
  NISAR_GSLC_STREAMING_DEFAULTS,
  planNisarSbasNetwork,
  preflightNisarGslcPair,
  runNisarGslcPair,
  runNisarGslcSbas,
  subscribeNisarGslcProgress,
  type NisarGslcFrequency,
  type NisarGslcPolarization,
  type NisarGslcPreflightResponse,
  type NisarGslcStreamingOptions,
  type NisarGslcUnwrapMethod,
  type NisarGslcUnwrapperBackend,
} from "@/lib/nisarGslcClient";

function extractNisarStreamingOptions(
  effectiveParams: Record<string, unknown>,
  paramOverrides: Record<string, unknown>,
): Required<NisarGslcStreamingOptions> {
  const pick = (key: string): unknown =>
    Object.prototype.hasOwnProperty.call(paramOverrides, key)
      ? paramOverrides[key]
      : effectiveParams[key];
  const streamingRaw = pick("streaming_mode");
  const ramRaw = pick("ram_budget_mb");
  const tileSizeRaw = pick("tile_size");
  const tileOverlapRaw = pick("tile_overlap");
  const backendRaw = pick("unwrapper_backend");
  return {
    streaming_mode:
      typeof streamingRaw === "boolean"
        ? streamingRaw
        : NISAR_GSLC_STREAMING_DEFAULTS.streaming_mode,
    ram_budget_mb:
      typeof ramRaw === "number" && Number.isFinite(ramRaw)
        ? Math.trunc(ramRaw)
        : NISAR_GSLC_STREAMING_DEFAULTS.ram_budget_mb,
    tile_size:
      typeof tileSizeRaw === "number" && Number.isFinite(tileSizeRaw)
        ? Math.trunc(tileSizeRaw)
        : NISAR_GSLC_STREAMING_DEFAULTS.tile_size,
    tile_overlap:
      typeof tileOverlapRaw === "number" && Number.isFinite(tileOverlapRaw)
        ? Math.trunc(tileOverlapRaw)
        : NISAR_GSLC_STREAMING_DEFAULTS.tile_overlap,
    unwrapper_backend: (
      typeof backendRaw === "string" && backendRaw.trim()
        ? backendRaw
        : NISAR_GSLC_STREAMING_DEFAULTS.unwrapper_backend
    ) as NisarGslcUnwrapperBackend,
  };
}

interface ExtractedNisarProcessingOptions {
  conda_env_path?: string;
  frequency: NisarGslcFrequency;
  polarization: NisarGslcPolarization;
  goldstein_enabled?: boolean;
  goldstein_alpha?: number;
  unwrap_method?: NisarGslcUnwrapMethod;
  coherence_threshold?: number;
  min_component_pixels?: number;
  multilook_x?: number;
  multilook_y?: number;
}

function extractNisarProcessingOptions(
  effectiveParams: Record<string, unknown>,
  paramOverrides: Record<string, unknown>,
  mode: "pair" | "sbas",
  condaEnvPath?: string | null,
): ExtractedNisarProcessingOptions {
  const freqRaw =
    typeof effectiveParams.nisar_frequency === "string"
      ? effectiveParams.nisar_frequency.trim().toUpperCase()
      : "";
  const frequency: NisarGslcFrequency = freqRaw === "B" ? "B" : "A";

  const polRaw =
    typeof effectiveParams.nisar_polarization === "string"
      ? effectiveParams.nisar_polarization.trim().toUpperCase()
      : "";
  const polarization: NisarGslcPolarization = polRaw === "VV" ? "VV" : "HH";

  const out: ExtractedNisarProcessingOptions = {
    frequency,
    polarization,
  };

  if (condaEnvPath && condaEnvPath.trim()) {
    out.conda_env_path = condaEnvPath.trim();
  }
  if (typeof effectiveParams.goldstein_enabled === "boolean") {
    out.goldstein_enabled = effectiveParams.goldstein_enabled;
  }
  if (
    effectiveParams.goldstein_alpha_mode === "fixed" &&
    typeof effectiveParams.goldstein_alpha === "number" &&
    Number.isFinite(effectiveParams.goldstein_alpha)
  ) {
    out.goldstein_alpha = effectiveParams.goldstein_alpha;
  }
  if (
    effectiveParams.unwrap_method === "mcf" ||
    effectiveParams.unwrap_method === "quality_guided"
  ) {
    out.unwrap_method = effectiveParams.unwrap_method;
  }
  const cohRaw =
    mode === "pair"
      ? effectiveParams.unwrap_coherence_threshold
      : effectiveParams.coherence_threshold;
  if (typeof cohRaw === "number" && Number.isFinite(cohRaw)) {
    out.coherence_threshold = cohRaw;
  }
  if (
    typeof effectiveParams.unwrap_min_component_pixels === "number" &&
    Number.isFinite(effectiveParams.unwrap_min_component_pixels)
  ) {
    out.min_component_pixels = Math.trunc(effectiveParams.unwrap_min_component_pixels);
  }
  if (
    Object.prototype.hasOwnProperty.call(paramOverrides, "multilook_range") &&
    typeof paramOverrides.multilook_range === "number" &&
    Number.isFinite(paramOverrides.multilook_range) &&
    paramOverrides.multilook_range > 0
  ) {
    out.multilook_x = Math.trunc(paramOverrides.multilook_range);
  }
  if (
    Object.prototype.hasOwnProperty.call(paramOverrides, "multilook_azimuth") &&
    typeof paramOverrides.multilook_azimuth === "number" &&
    Number.isFinite(paramOverrides.multilook_azimuth) &&
    paramOverrides.multilook_azimuth > 0
  ) {
    out.multilook_y = Math.trunc(paramOverrides.multilook_azimuth);
  }
  return out;
}

export interface InsarStandardWorkbenchViewProps {
  active: boolean;
  onSwitchToClassicStep: (step?: "01" | "02" | "03" | "04" | "05") => void;
  earthdataReady: boolean;
  creditsSummary: string;
  mintpyReady: boolean;
  mintpyLabel: string;
  assistantOpen: boolean;
  onToggleAssistant: () => void;
  onOpenAccountSettings: () => void;
  onOpenRuntimeSettings?: () => void;
  scenes: readonly SceneRow[];
  pairingNetwork: InsarBaselineNetwork | null;
  availableStacks: readonly IfgStackSummary[];
  jobsPanelNode: React.ReactNode;
  pipelineState: string | null;
  hasResults: boolean;
  resultMeta: string | null;
  modeQuality: InsarModeQualityVerdict | null;
  workspaceDir: string | null;
  overviewPreviewDataUrl?: string | null;
  overviewStats?: {
    min_mm_yr?: number | null;
    max_mm_yr?: number | null;
    mean_mm_yr?: number | null;
    p95_abs_mm_yr?: number | null;
    p98_abs_mm_yr?: number | null;
    vabs_applied_mm_yr?: number | null;
    vabs_override_mm_yr?: number | null;
    full_valid_pixels?: number | null;
    valid_sampled_pixels?: number | null;
    applied_min_spatial_coh?: number | null;
    applied_max_velocity_std_mm_yr?: number | null;
    filter_relaxed?: boolean;
  } | null;
  velocityColormap?: InsarVelocityColormap;
  velocityMinSpatialCoh?: number;
  velocityVabsOverride?: number | null;
  velocityStretchMode?: "auto" | "symmetric" | "asymmetric";
  velocityVminOverride?: number | null;
  velocityVmaxOverride?: number | null;
  requestedVelocityColormap?: InsarVelocityColormap;
  requestedVelocityStretchMode?: "auto" | "symmetric" | "asymmetric";
  requestedVelocityVabsOverride?: number | null;
  requestedVelocityVminOverride?: number | null;
  requestedVelocityVmaxOverride?: number | null;
  condaEnvPath?: string | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
  activeVelocityFile?: string | null;
  deformationTifPath?: string | null;
  onChangeVelocityDisplay?: (patch: InsarVelocityDisplayPatch) => void;
  logsTail: readonly string[];
  logsByStep: ReadonlyArray<{ step: string; line: string }>;
  stageRecords?: ReadonlyArray<{ step: string; status: string; duration_ms?: number | null }>;
  onDiagnoseError?: (summary?: string | null) => void;
  onInterpretResults?: () => void;
  onTriggerLocalQcDiagnose?: () => void;
  onTriggerLocalL2Orchestrate?: () => void;
  /** External refresh counter incremented when persistent parent records a run or binding. */
  projectRefreshNonce?: number;
  /** Notifies persistent parent of active project inspection so run recording survives view switches. */
  onActiveProjectChange?: (inspection: InsarProjectInspection | null) => void;
  /** Real IPC actions delegated straight to the persistent InsarInversionTab controller. */
  onRequestRunPipeline?: (
    effectiveParams: Record<string, unknown>,
    linkedWorkspaceDir: string | null,
    linkedManifestId: string | null,
  ) => void;
  onRequestCancelPipeline?: (linkedWorkspaceDir: string | null) => void;
  onHydrateWorkspace?: (workspaceDir: string | null, projectId?: string | null) => void;
  onSyncEffectiveParams?: (effectiveParams: Record<string, unknown>) => void;
  onRequestImportLocalDir?: () => void;
  onRequestVerifyStack?: (stackId: string) => void;
  onRequestPrepareWorkspace?: (stackId: string) => void;
  onRequestPushToMap?: (workspaceDir?: string | null) => Promise<void> | void;
  onPushLocalBurstToMap?: (layer: InsarMapOverlayLayer) => void;
  onOpenLocalHyp3DinsarPair?: (inputPath: string) => void | Promise<void>;
  openingLocalHyp3Pair?: boolean;
  activeDinsarPair?: Hyp3DinsarPairResult | null;
  onReopenActiveDinsarMap?: () => void;
  workflowFamily?: InsarWorkflowFamily;
  onChangeWorkflowFamily?: (family: InsarWorkflowFamily) => void;
  backgroundJobStatus?: InsarWorkbenchBackgroundJobStatus | null;
  onCloudJobsNodeActiveChange?: (selected: boolean) => void;
}

const DEFAULT_FALLBACK_NODE_ID = "l2_stack_prepare";

/**
 * Standardized InSAR Studio Workbench orchestrator (Phase 1 UI skeleton wired
 * to Phase 0 `insar_project` contracts, live HyP3/MintPy runtime state, and
 * embedded MapLibre previews).
 */
export function InsarStandardWorkbenchView({
  active,
  onSwitchToClassicStep,
  earthdataReady,
  creditsSummary,
  mintpyReady,
  mintpyLabel,
  assistantOpen,
  onToggleAssistant,
  onOpenAccountSettings,
  onOpenRuntimeSettings,
  scenes,
  pairingNetwork,
  availableStacks,
  jobsPanelNode,
  pipelineState,
  hasResults,
  resultMeta,
  modeQuality,
  workspaceDir,
  overviewPreviewDataUrl = null,
  overviewStats = null,
  velocityColormap = "roma",
  velocityMinSpatialCoh = 0.4,
  velocityVabsOverride = null,
  velocityStretchMode = "auto",
  velocityVminOverride = null,
  velocityVmaxOverride = null,
  requestedVelocityColormap,
  requestedVelocityStretchMode,
  requestedVelocityVabsOverride,
  requestedVelocityVminOverride,
  requestedVelocityVmaxOverride,
  condaEnvPath = null,
  referenceLat = null,
  referenceLon = null,
  activeVelocityFile = null,
  deformationTifPath = null,
  onChangeVelocityDisplay,
  logsTail,
  logsByStep,
  stageRecords = [],
  onDiagnoseError,
  onInterpretResults,
  onTriggerLocalQcDiagnose,
  onTriggerLocalL2Orchestrate,
  projectRefreshNonce = 0,
  onActiveProjectChange,
  onRequestRunPipeline,
  onRequestCancelPipeline,
  onHydrateWorkspace,
  onSyncEffectiveParams,
  onRequestImportLocalDir,
  onRequestVerifyStack,
  onRequestPrepareWorkspace,
  onRequestPushToMap,
  onPushLocalBurstToMap,
  onOpenLocalHyp3DinsarPair,
  openingLocalHyp3Pair = false,
  activeDinsarPair = null,
  onReopenActiveDinsarMap,
  workflowFamily,
  onChangeWorkflowFamily,
  backgroundJobStatus = null,
  onCloudJobsNodeActiveChange,
}: InsarStandardWorkbenchViewProps) {
  const { t } = useI18n();
  const [projects, setProjects] = useState<InsarProjectIndexEntry[]>([]);
  const [inspection, setInspection] = useState<InsarProjectInspection | null>(null);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(DEFAULT_FALLBACK_NODE_ID);
  const [selectedAssetId, setSelectedAssetId] = useState<string | null>(null);
  const [assetExplorerOpen, setAssetExplorerOpen] = useState<boolean>(() =>
    typeof window !== "undefined" ? window.innerWidth >= 1024 : true,
  );
  const [isDesktopViewport, setIsDesktopViewport] = useState<boolean>(() =>
    typeof window !== "undefined" ? window.innerWidth >= 1080 : true,
  );

  // [P2 #7] Auto-collapse Asset Explorer on live resize below 1024px so backdrop never traps viewport.
  useEffect(() => {
    if (typeof window === "undefined") return;
    const handleResize = () => {
      setAssetExplorerOpen(window.innerWidth >= 1024);
      setIsDesktopViewport(window.innerWidth >= 1080);
    };
    window.addEventListener("resize", handleResize);
    if (typeof window.matchMedia === "function") {
      const mql = window.matchMedia("(min-width: 1024px)");
      const handleMedia = (e: MediaQueryListEvent) => setAssetExplorerOpen(e.matches);
      mql.addEventListener?.("change", handleMedia);
      return () => {
        window.removeEventListener("resize", handleResize);
        mql.removeEventListener?.("change", handleMedia);
      };
    }
    return () => {
      window.removeEventListener("resize", handleResize);
    };
  }, []);
  const [mobilePane, setMobilePane] = useState<"inspector" | "viewport">("inspector");
  const [compareMode, setCompareMode] = useState(false);
  const [selectedCompareRunIds, setSelectedCompareRunIds] = useState<string[]>([]);
  const [createDialogOpen, setCreateDialogOpen] = useState(false);
  const [creatingProject, setCreatingProject] = useState(false);
  const [createProjectError, setCreateProjectError] = useState<string | null>(null);
  const [dinsarImportOpen, setDinsarImportOpen] = useState(false);
  const [dinsarImportPath, setDinsarImportPath] = useState("");
  const [burstPreflightBusyByProject, setBurstPreflightBusyByProject] = useState<
    Record<string, boolean>
  >({});
  const [sbasPreflightBusyByProject, setSbasPreflightBusyByProject] = useState<
    Record<string, boolean>
  >({});
  const [sbasPreflightResultByProject, setSbasPreflightResultByProject] = useState<
    Record<string, LocalSbasPreflightResponse | null>
  >({});
  const [sbasPreflightErrorByProject, setSbasPreflightErrorByProject] = useState<
    Record<string, string | null>
  >({});
  const [sbasRunningByProject, setSbasRunningByProject] = useState<Record<string, boolean>>({});
  const [sbasLogsByProject, setSbasLogsByProject] = useState<Record<string, string[]>>({});
  const [burstPreflightResultByProject, setBurstPreflightResultByProject] = useState<
    Record<string, LocalBurstPreflightResponse | null>
  >({});
  const [burstPreflightErrorByProject, setBurstPreflightErrorByProject] = useState<
    Record<string, string | null>
  >({});
  const [burstRunningByProject, setBurstRunningByProject] = useState<Record<string, boolean>>({});
  const [burstLogsByProject, setBurstLogsByProject] = useState<Record<string, string[]>>({});
  const activeProjectIdRef = useRef<string | null>(null);
  const activeNisarRunByProjectRef = useRef<Record<string, "pair" | "sbas" | null>>({});
  const sbasSaveReqIdByProjectRef = useRef<Record<string, number>>({});
  const sbasPreflightReqIdByProjectRef = useRef<Record<string, number>>({});
  const sbasPreflightGenByProjectRef = useRef<Record<string, number>>({});
  const lastHydratedKeyRef = useRef<string | null>(null);
  const lastSyncedFamilyKeyRef = useRef<string | null>(null);

  const invalidateSbasPreflight = useCallback((projectId: string) => {
    sbasPreflightGenByProjectRef.current[projectId] =
      (sbasPreflightGenByProjectRef.current[projectId] ?? 0) + 1;
    setSbasPreflightResultByProject((prev) => ({ ...prev, [projectId]: null }));
    setSbasPreflightErrorByProject((prev) => ({ ...prev, [projectId]: null }));
  }, []);

  const canCallProjectApi = isTauriDesktopHost() || hasInsarProjectTestAdapterForTests();

  const applyInspection = useCallback(
    (next: InsarProjectInspection | null, resetNode = false) => {
      activeProjectIdRef.current = next?.manifest.project_id ?? null;
      setInspection(next);
      onActiveProjectChange?.(next);
      if (next) {
        const familyKey = `${next.manifest.project_id}::${next.manifest.active_recipe_id}`;
        if (familyKey !== lastSyncedFamilyKeyRef.current) {
          lastSyncedFamilyKeyRef.current = familyKey;
          onChangeWorkflowFamily?.(inferInsarWorkflowFamily(next.manifest.active_recipe_id));
        }
        onSyncEffectiveParams?.(next.effective_params);
        if (resetNode) {
          setSelectedNodeId(next.recipe.nodes[0]?.node_id ?? null);
        } else {
          setSelectedNodeId((prev) =>
            prev && next.recipe.nodes.some((n) => n.node_id === prev)
              ? prev
              : (next.recipe.nodes[0]?.node_id ?? null),
          );
        }
        const ws = next.manifest.linked_mintpy_workspace_dir?.trim() || null;
        // [R4-1] manifest.runs is appended chronologically; pick the newest run
        // by max finished_at (falling back to the last entry), NEVER runs[0].
        const latestRun =
          next.manifest.runs.length > 0
            ? next.manifest.runs.reduce((best, cur) => {
                const bTs = best.finished_at ?? best.created_at ?? "";
                const cTs = cur.finished_at ?? cur.created_at ?? "";
                return cTs >= bTs ? cur : best;
              })
            : null;
        const latestRunId = latestRun?.run_id ?? "";
        const hydrateKey = `${next.manifest.project_id}::${ws ?? ""}::${latestRunId}`;
        if (hydrateKey !== lastHydratedKeyRef.current) {
          lastHydratedKeyRef.current = hydrateKey;
          onHydrateWorkspace?.(ws, next.manifest.project_id);
        }
      } else if (lastHydratedKeyRef.current !== null) {
        lastHydratedKeyRef.current = null;
        lastSyncedFamilyKeyRef.current = null;
        onHydrateWorkspace?.(null, null);
      }
    },
    [onActiveProjectChange, onChangeWorkflowFamily, onHydrateWorkspace, onSyncEffectiveParams],
  );

  // Mutual exclusion with right assistant drawer on <1440px viewports (including 1080x760),
  // both when opening the assistant drawer and on live window resizes.
  useEffect(() => {
    if (!assistantOpen || typeof window === "undefined") return;
    if (window.innerWidth < 1440) {
      setAssetExplorerOpen(false);
    }
    const handleResize = () => {
      if (window.innerWidth < 1440) {
        setAssetExplorerOpen(false);
      }
    };
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, [assistantOpen]);

  const refreshProjectListAndActive = useCallback(
    async (preferProjectId?: string | null) => {
      if (!canCallProjectApi) return;
      try {
        const list = await listInsarProjects();
        setProjects(list);
        const targetId =
          preferProjectId ??
          inspection?.manifest.project_id ??
          list.find((p) => p.exists_on_disk)?.project_id ??
          null;
        if (targetId) {
          const next = await inspectInsarProject({ project_id: targetId });
          if (
            activeProjectIdRef.current !== null &&
            activeProjectIdRef.current !== targetId
          ) {
            return;
          }
          applyInspection(next);
        }
      } catch {
        // Non-fatal; empty state remains visible.
      }
    },
    [applyInspection, canCallProjectApi, inspection?.manifest.project_id],
  );

  useEffect(() => {
    if (!active) return;
    void refreshProjectListAndActive();
  }, [active, projectRefreshNonce]); // eslint-disable-line react-hooks/exhaustive-deps

  const handleSelectProject = useCallback(
    async (projectId: string) => {
      if (!canCallProjectApi) return;
      try {
        activeProjectIdRef.current = projectId;
        await openInsarProject({ project_id: projectId });
        const next = await inspectInsarProject({ project_id: projectId });
        if (activeProjectIdRef.current !== projectId) return;
        lastHydratedKeyRef.current = null;
        setSelectedAssetId(null);
        setSelectedCompareRunIds([]);
        setCompareMode(false);
        applyInspection(next, true);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text:
            err instanceof Error
              ? err.message
              : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, t],
  );

  const handleCreateProject = useCallback(
    async (request: InsarProjectCreateRequest) => {
      if (!canCallProjectApi) {
        setCreateProjectError(t("panels.insarWorkbench.createProjectError"));
        return;
      }
      setCreatingProject(true);
      setCreateProjectError(null);
      try {
        const manifest = await createInsarProject(request);
        const list = await listInsarProjects();
        const next = await inspectInsarProject({ project_id: manifest.project_id });
        setProjects(list);
        lastHydratedKeyRef.current = null;
        applyInspection(next, true);
        setCreateDialogOpen(false);
        emitTopToast({
          tone: "success",
          text: t("panels.insarWorkbench.projectCreatedToast", {
            name: manifest.name,
          }),
        });
      } catch (err) {
        setCreateProjectError(
          err instanceof Error
            ? err.message
            : t("panels.insarWorkbench.createProjectError"),
        );
      } finally {
        setCreatingProject(false);
      }
    },
    [applyInspection, canCallProjectApi, t],
  );

  const handleAdoptProject = useCallback(
    async (rootDir: string) => {
      if (!canCallProjectApi) {
        setCreateProjectError(t("panels.insarWorkbench.openProjectError"));
        return;
      }
      setCreatingProject(true);
      setCreateProjectError(null);
      try {
        const manifest = await openInsarProject({ root_dir: rootDir });
        const list = await listInsarProjects();
        const next = await inspectInsarProject({ project_id: manifest.project_id });
        setProjects(list);
        lastHydratedKeyRef.current = null;
        setSelectedAssetId(null);
        setSelectedCompareRunIds([]);
        setCompareMode(false);
        applyInspection(next, true);
        setCreateDialogOpen(false);
        emitTopToast({
          tone: "success",
          text: t("panels.insarWorkbench.projectOpenedToast", {
            name: manifest.name,
          }),
        });
      } catch (err) {
        setCreateProjectError(
          err instanceof Error
            ? err.message
            : t("panels.insarWorkbench.openProjectError"),
        );
      } finally {
        setCreatingProject(false);
      }
    },
    [applyInspection, canCallProjectApi, t],
  );

  const handleSelectRecipe = useCallback(
    async (recipeId: InsarSopRecipeId) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          active_recipe_id: recipeId,
        });
        applyInspection(next, true);
        onChangeWorkflowFamily?.(inferInsarWorkflowFamily(next.manifest.active_recipe_id));
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handleSelectL2Engine = useCallback(
    async (engine: InsarL2EngineKind) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          active_l2_engine: engine,
        });
        applyInspection(next);
      } catch {
        // Preserve previous engine on backend rejection.
      }
    },
    [applyInspection, canCallProjectApi, inspection],
  );

  const handleUpdateParam = useCallback(
    async (key: string, value: unknown) => {
      if (!canCallProjectApi || !inspection) return;
      const targetProjectId = inspection.manifest.project_id;
      const merged = { ...inspection.manifest.param_overrides, [key]: value };
      if (
        key === "max_temporal_baseline_days" ||
        key === "max_perp_baseline_m" ||
        key === "k_nearest" ||
        key === "unwrap_method" ||
        key === "coherence_threshold" ||
        key === "multilook_range" ||
        key === "multilook_azimuth"
      ) {
        invalidateSbasPreflight(targetProjectId);
      }
      try {
        const next = await updateInsarProjectRecipe({
          project_id: targetProjectId,
          param_overrides: merged,
        });
        applyInspection(next);
      } catch {
        // Locked parameter rejections keep state truthful.
      }
    },
    [applyInspection, canCallProjectApi, inspection, invalidateSbasPreflight],
  );

  const handleResetSopDefaults = useCallback(async () => {
    if (!canCallProjectApi || !inspection) return;
    const targetProjectId = inspection.manifest.project_id;
    invalidateSbasPreflight(targetProjectId);
    try {
      const next = await updateInsarProjectRecipe({
        project_id: targetProjectId,
        param_overrides: {},
      });
      applyInspection(next);
    } catch {
      // Preserve previous overrides on failure.
    }
  }, [applyInspection, canCallProjectApi, inspection, invalidateSbasPreflight]);

  const handleBindStack = useCallback(
    async (manifestId: string | null) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          linked_manifest_id: manifestId,
        });
        applyInspection(next);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handleBindWorkspace = useCallback(
    async (nextWs: string | null) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          linked_mintpy_workspace_dir: nextWs,
        });
        lastHydratedKeyRef.current = null;
        applyInspection(next);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handleSelectAsset = useCallback((asset: InsarAssetNode) => {
    setSelectedAssetId(asset.asset_id);
    if (asset.producer_node_id) {
      setSelectedNodeId(asset.producer_node_id);
    }
    setMobilePane("viewport");
  }, []);

  const handleToggleCompareMode = useCallback(() => {
    setCompareMode((prev) => {
      if (prev) setSelectedCompareRunIds([]);
      return !prev;
    });
  }, []);

  const handleToggleCompareRunId = useCallback((targetRunId: string) => {
    setSelectedCompareRunIds((prev) => {
      if (prev.includes(targetRunId)) {
        return prev.filter((id) => id !== targetRunId);
      }
      if (prev.length >= 2) return prev;
      return [...prev, targetRunId];
    });
  }, []);

  // Listen for live progress events from local pure-Rust single-burst D-InSAR runs,
  // routed strictly into the matching project bucket with an unmount race guard.
  useEffect(() => {
    if (!canCallProjectApi) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void subscribeLocalBurstProgress((p) => {
      const pid = p.project_id?.trim();
      if (!pid) return;
      const line = `[${p.progress_pct.toFixed(0)}%] ${p.stage}: ${p.message}`;
      setBurstLogsByProject((prevMap) => {
        const prev = prevMap[pid] ?? [];
        if (
          prev.length > 0 &&
          (prev[prev.length - 1] === line ||
            (p.stage === "done" && prev[prev.length - 1].startsWith("[100%] done:")))
        ) {
          return prevMap;
        }
        return { ...prevMap, [pid]: [...prev.slice(-199), line] };
      });
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [canCallProjectApi]);

  // Listen for live progress events from NISAR L2 GSLC pair/SBAS runs.
  useEffect(() => {
    if (!isTauriDesktopHost() && !hasNisarGslcTestTransportForTests()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void subscribeNisarGslcProgress((evt) => {
      if (disposed) return;
      const pid = activeProjectIdRef.current;
      if (!pid) return;
      const kind = activeNisarRunByProjectRef.current[pid];
      if (!kind) return;
      const rawProg =
        typeof evt.progress === "number" && Number.isFinite(evt.progress) ? evt.progress : 0;
      const pct = Math.max(0, Math.min(100, Math.round(rawProg <= 1 ? rawProg * 100 : rawProg)));
      const line = `[${pct}%] ${evt.stage}: ${evt.message ?? ""}`.trim();
      if (kind === "pair") {
        setBurstLogsByProject((prevMap) => ({
          ...prevMap,
          [pid]: [...(prevMap[pid] ?? []).slice(-199), line],
        }));
      } else {
        setSbasLogsByProject((prevMap) => ({
          ...prevMap,
          [pid]: [...(prevMap[pid] ?? []).slice(-299), line],
        }));
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const burstSaveReqIdRef = useRef(0);
  const handleUpdateLocalBurstInputs = useCallback(
    async (inputs: LocalBurstPairInputs): Promise<boolean> => {
      if (!canCallProjectApi || !inspection) return false;
      const groups = inputs.subswath_groups ?? [];
      if (
        groups.length === 1 ||
        groups.some(
          (g) =>
            g.pairs.length === 0 ||
            g.pairs.some(
              (p) =>
                !p.master_tiff.trim() ||
                !p.master_xml.trim() ||
                !p.secondary_tiff.trim() ||
                !p.secondary_xml.trim(),
            ),
        )
      ) {
        return false;
      }
      const targetProjectId = inspection.manifest.project_id;
      const reqId = ++burstSaveReqIdRef.current;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: targetProjectId,
          local_burst_inputs: inputs,
        });
        if (
          activeProjectIdRef.current === targetProjectId &&
          burstSaveReqIdRef.current === reqId
        ) {
          applyInspection(next);
        }
        return true;
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
        return false;
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handlePreflightLocalBurst = useCallback(
    async (inputs: LocalBurstPairInputs) => {
      if (!canCallProjectApi || !inspection) return;
      const targetProjectId = inspection.manifest.project_id;
      const isNisarPair =
        isNisarGslcH5Path(inputs.master_tiff) && isNisarGslcH5Path(inputs.secondary_tiff);
      if (isNisarPair) {
        const procOpts = extractNisarProcessingOptions(
          inspection.effective_params,
          inspection.manifest.param_overrides,
          "pair",
          condaEnvPath,
        );
        setBurstPreflightBusyByProject((prev) => ({ ...prev, [targetProjectId]: true }));
        setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
        setBurstPreflightResultByProject((prev) => ({ ...prev, [targetProjectId]: null }));
        try {
          const nisarResp = await preflightNisarGslcPair({
            project_id: targetProjectId,
            root_dir: inspection.manifest.root_dir,
            master_h5: inputs.master_tiff!.trim(),
            secondary_h5: inputs.secondary_tiff!.trim(),
            conda_env_path: procOpts.conda_env_path,
            frequency: procOpts.frequency,
            polarization: procOpts.polarization,
            aoi_wgs84_bbox: inspection.manifest.aoi_summary?.bbox_wgs84 ?? undefined,
          });
          setBurstPreflightResultByProject((prev) => ({
            ...prev,
            [targetProjectId]: {
              ok: nisarResp.ok,
              plan: {
                subswath: `NISAR-GSLC (EPSG:${nisarResp.epsg})`,
                polarization: procOpts.polarization,
                output_height: nisarResp.overlap_height,
                output_width: nisarResp.overlap_width,
                temporal_baseline_days: nisarResp.temporal_baseline_days,
              },
            } as unknown as LocalBurstPreflightResponse,
          }));
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
        } finally {
          setBurstPreflightBusyByProject((prev) => ({ ...prev, [targetProjectId]: false }));
        }
        return;
      }
      if (
        !inputs.master_tiff?.trim() ||
        !inputs.master_xml?.trim() ||
        !inputs.secondary_tiff?.trim() ||
        !inputs.secondary_xml?.trim()
      ) {
        return;
      }
      const rawExtra = inputs.extra_burst_pairs ?? [];
      if (rawExtra.length > 8) {
        setBurstPreflightErrorByProject((prev) => ({
          ...prev,
          [targetProjectId]: t("panels.insarWorkbench.burstExtraPairLimitErr"),
        }));
        return;
      }
      const normalizedExtra: Array<{
        master_tiff: string;
        master_xml: string;
        secondary_tiff: string;
        secondary_xml: string;
      }> = [];
      for (let idx = 0; idx < rawExtra.length; idx += 1) {
        const p = rawExtra[idx];
        const norm = {
          master_tiff: p.master_tiff.trim(),
          master_xml: p.master_xml.trim(),
          secondary_tiff: p.secondary_tiff.trim(),
          secondary_xml: p.secondary_xml.trim(),
        };
        if (!norm.master_tiff || !norm.master_xml || !norm.secondary_tiff || !norm.secondary_xml) {
          setBurstPreflightErrorByProject((prev) => ({
            ...prev,
            [targetProjectId]: t("panels.insarWorkbench.burstExtraPairIncompleteErr", {
              n: String(idx + 2),
            }),
          }));
          return;
        }
        normalizedExtra.push(norm);
      }
      const rawSwGroups = inputs.subswath_groups ?? [];
      if (rawSwGroups.length === 1) {
        setBurstPreflightErrorByProject((prev) => ({
          ...prev,
          [targetProjectId]: t("panels.insarWorkbench.subswathGroupsMinHint"),
        }));
        return;
      }
      for (const grp of rawSwGroups) {
        if (grp.pairs.length === 0) {
          setBurstPreflightErrorByProject((prev) => ({
            ...prev,
            [targetProjectId]: t("panels.insarWorkbench.subswathGroupPairIncompleteErr", {
              subswath: grp.subswath,
              n: "1",
            }),
          }));
          return;
        }
        const badIdx = grp.pairs.findIndex(
          (p) =>
            !p.master_tiff.trim() ||
            !p.master_xml.trim() ||
            !p.secondary_tiff.trim() ||
            !p.secondary_xml.trim(),
        );
        if (badIdx >= 0) {
          setBurstPreflightErrorByProject((prev) => ({
            ...prev,
            [targetProjectId]: t("panels.insarWorkbench.subswathGroupPairIncompleteErr", {
              subswath: grp.subswath,
              n: String(badIdx + 1),
            }),
          }));
          return;
        }
      }
      setBurstPreflightBusyByProject((prev) => ({ ...prev, [targetProjectId]: true }));
      setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
      setBurstPreflightResultByProject((prev) => ({ ...prev, [targetProjectId]: null }));
      try {
        const resp = await insarPreflightLocalBurstIfg({
          project_id: targetProjectId,
          master_tiff: inputs.master_tiff.trim(),
          master_xml: inputs.master_xml.trim(),
          secondary_tiff: inputs.secondary_tiff.trim(),
          secondary_xml: inputs.secondary_xml.trim(),
          dem_path: inputs.dem_path?.trim() || null,
          master_eof: inputs.master_eof?.trim() || null,
          secondary_eof: inputs.secondary_eof?.trim() || null,
          multilook_range: Number(inspection.effective_params.multilook_range ?? 10),
          multilook_azimuth: Number(inspection.effective_params.multilook_azimuth ?? 2),
          write_rslc: Boolean(inspection.effective_params.write_rslc ?? true),
          goldstein_enabled: Boolean(inspection.effective_params.goldstein_enabled ?? true),
          goldstein_alpha_mode: String(
            inspection.effective_params.goldstein_alpha_mode ?? "adaptive",
          ),
          goldstein_alpha: Number(inspection.effective_params.goldstein_alpha ?? 0.5),
          unwrap_method: String(inspection.effective_params.unwrap_method ?? "mcf"),
          unwrap_coherence_threshold: Number(
            inspection.effective_params.unwrap_coherence_threshold ?? 0.25,
          ),
          unwrap_min_component_pixels: Number(
            inspection.effective_params.unwrap_min_component_pixels ?? 64,
          ),
          geocode_enabled:
            (inputs.subswath_groups?.length ?? 0) >= 2
              ? true
              : Boolean(inspection.effective_params.geocode_enabled ?? true),
          geocode_resolution_deg:
            (inputs.subswath_groups?.length ?? 0) >= 2 &&
            !Object.prototype.hasOwnProperty.call(
              inspection.manifest.param_overrides,
              "geocode_resolution_deg",
            )
              ? 0.00036
              : Number(
                  inspection.effective_params.geocode_resolution_deg ?? 0.0002777777777777778,
                ),
          extra_burst_pairs: normalizedExtra,
          subswath_groups: inputs.subswath_groups ?? [],
          esd_enabled: inputs.esd_enabled ?? true,
        });
        setBurstPreflightResultByProject((prev) => ({ ...prev, [targetProjectId]: resp }));
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
      } finally {
        setBurstPreflightBusyByProject((prev) => ({ ...prev, [targetProjectId]: false }));
      }
    },
    [canCallProjectApi, condaEnvPath, inspection],
  );

  const handleRunLocalBurst = useCallback(
    async (inputs: LocalBurstPairInputs) => {
      if (!canCallProjectApi || !inspection) return;
      const targetProjectId = inspection.manifest.project_id;
      const isNisarPair =
        isNisarGslcH5Path(inputs.master_tiff) && isNisarGslcH5Path(inputs.secondary_tiff);
      if (isNisarPair) {
        const streamingOpts = extractNisarStreamingOptions(
          inspection.effective_params,
          inspection.manifest.param_overrides,
        );
        const procOpts = extractNisarProcessingOptions(
          inspection.effective_params,
          inspection.manifest.param_overrides,
          "pair",
          condaEnvPath,
        );
        setBurstRunningByProject((prev) => ({ ...prev, [targetProjectId]: true }));
        setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
        activeNisarRunByProjectRef.current[targetProjectId] = "pair";
        setBurstLogsByProject((prev) => ({
          ...prev,
          [targetProjectId]: ["[0%] start: Starting NISAR L2 GSLC interferogram pair"],
        }));
        try {
          const updated = await updateInsarProjectRecipe({
            project_id: targetProjectId,
            local_burst_inputs: {
              ...inputs,
              master_tiff: inputs.master_tiff!.trim(),
              secondary_tiff: inputs.secondary_tiff!.trim(),
            },
          });
          if (activeProjectIdRef.current === targetProjectId) {
            applyInspection(updated);
          }
          const runResp = await runNisarGslcPair({
            project_id: targetProjectId,
            root_dir: inspection.manifest.root_dir,
            master_h5: inputs.master_tiff!.trim(),
            secondary_h5: inputs.secondary_tiff!.trim(),
            aoi_wgs84_bbox: inspection.manifest.aoi_summary?.bbox_wgs84 ?? undefined,
            ...procOpts,
            ...streamingOpts,
          });
          const doneLine = `[100%] done: mean_coh=${runResp.qc_report.mean_coherence.toFixed(3)} (${(runResp.qc_report.total_elapsed_ms / 1000).toFixed(2)}s)`;
          setBurstLogsByProject((prevMap) => ({
            ...prevMap,
            [targetProjectId]: [...(prevMap[targetProjectId] ?? []), doneLine],
          }));
          if (activeProjectIdRef.current === targetProjectId) {
            const refreshed = await inspectInsarProject({ project_id: targetProjectId });
            if (activeProjectIdRef.current === targetProjectId) {
              applyInspection(refreshed);
              setSelectedNodeId("l2_local_coreg_ifg");
              setMobilePane("viewport");
            }
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
          setBurstLogsByProject((prevMap) => ({
            ...prevMap,
            [targetProjectId]: [...(prevMap[targetProjectId] ?? []), `[error] ${msg}`],
          }));
          if (activeProjectIdRef.current === targetProjectId) {
            emitTopToast({ tone: "danger", text: msg });
          }
        } finally {
          activeNisarRunByProjectRef.current[targetProjectId] = null;
          setBurstRunningByProject((prev) => ({ ...prev, [targetProjectId]: false }));
        }
        return;
      }
      if (
        !inputs.master_tiff?.trim() ||
        !inputs.master_xml?.trim() ||
        !inputs.secondary_tiff?.trim() ||
        !inputs.secondary_xml?.trim()
      ) {
        return;
      }
      const rawExtra = inputs.extra_burst_pairs ?? [];
      if (rawExtra.length > 8) {
        setBurstPreflightErrorByProject((prev) => ({
          ...prev,
          [targetProjectId]: t("panels.insarWorkbench.burstExtraPairLimitErr"),
        }));
        return;
      }
      const normalizedExtra: Array<{
        master_tiff: string;
        master_xml: string;
        secondary_tiff: string;
        secondary_xml: string;
      }> = [];
      for (let idx = 0; idx < rawExtra.length; idx += 1) {
        const p = rawExtra[idx];
        const norm = {
          master_tiff: p.master_tiff.trim(),
          master_xml: p.master_xml.trim(),
          secondary_tiff: p.secondary_tiff.trim(),
          secondary_xml: p.secondary_xml.trim(),
        };
        if (!norm.master_tiff || !norm.master_xml || !norm.secondary_tiff || !norm.secondary_xml) {
          setBurstPreflightErrorByProject((prev) => ({
            ...prev,
            [targetProjectId]: t("panels.insarWorkbench.burstExtraPairIncompleteErr", {
              n: String(idx + 2),
            }),
          }));
          return;
        }
        normalizedExtra.push(norm);
      }
      const rawSwGroups = inputs.subswath_groups ?? [];
      if (rawSwGroups.length === 1) {
        setBurstPreflightErrorByProject((prev) => ({
          ...prev,
          [targetProjectId]: t("panels.insarWorkbench.subswathGroupsMinHint"),
        }));
        return;
      }
      for (const grp of rawSwGroups) {
        if (grp.pairs.length === 0) {
          setBurstPreflightErrorByProject((prev) => ({
            ...prev,
            [targetProjectId]: t("panels.insarWorkbench.subswathGroupPairIncompleteErr", {
              subswath: grp.subswath,
              n: "1",
            }),
          }));
          return;
        }
        const badIdx = grp.pairs.findIndex(
          (p) =>
            !p.master_tiff.trim() ||
            !p.master_xml.trim() ||
            !p.secondary_tiff.trim() ||
            !p.secondary_xml.trim(),
        );
        if (badIdx >= 0) {
          setBurstPreflightErrorByProject((prev) => ({
            ...prev,
            [targetProjectId]: t("panels.insarWorkbench.subswathGroupPairIncompleteErr", {
              subswath: grp.subswath,
              n: String(badIdx + 1),
            }),
          }));
          return;
        }
      }
      const normalizedInputs: LocalBurstPairInputs = {
        master_tiff: inputs.master_tiff.trim(),
        master_xml: inputs.master_xml.trim(),
        secondary_tiff: inputs.secondary_tiff.trim(),
        secondary_xml: inputs.secondary_xml.trim(),
        dem_path: inputs.dem_path?.trim() || null,
        master_eof: inputs.master_eof?.trim() || null,
        secondary_eof: inputs.secondary_eof?.trim() || null,
        extra_burst_pairs: normalizedExtra,
        subswath_groups: inputs.subswath_groups ?? [],
        esd_enabled: inputs.esd_enabled ?? true,
      };
      const mlRange = Number(inspection.effective_params.multilook_range ?? 10);
      const mlAzimuth = Number(inspection.effective_params.multilook_azimuth ?? 2);
      const writeRslc = Boolean(inspection.effective_params.write_rslc ?? true);
      const goldsteinEnabled = Boolean(inspection.effective_params.goldstein_enabled ?? true);
      const goldsteinAlphaMode = String(
        inspection.effective_params.goldstein_alpha_mode ?? "adaptive",
      );
      const goldsteinAlpha = Number(inspection.effective_params.goldstein_alpha ?? 0.5);
      const unwrapMethod = String(inspection.effective_params.unwrap_method ?? "mcf");
      const unwrapCohThresh = Number(
        inspection.effective_params.unwrap_coherence_threshold ?? 0.25,
      );
      const unwrapMinPx = Number(
        inspection.effective_params.unwrap_min_component_pixels ?? 64,
      );
      const isMultiSw = (inputs.subswath_groups?.length ?? 0) >= 2;
      const hasExplicitGeoRes = Object.prototype.hasOwnProperty.call(
        inspection.manifest.param_overrides,
        "geocode_resolution_deg",
      );
      const geocodeEnabled = isMultiSw
        ? true
        : Boolean(inspection.effective_params.geocode_enabled ?? true);
      const geocodeResDeg =
        isMultiSw && !hasExplicitGeoRes
          ? 0.00036
          : Number(inspection.effective_params.geocode_resolution_deg ?? 0.0002777777777777778);
      const totalBursts = 1 + normalizedExtra.length;
      setBurstRunningByProject((prev) => ({ ...prev, [targetProjectId]: true }));
      setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
      setBurstLogsByProject((prev) => ({
        ...prev,
        [targetProjectId]: [
          totalBursts > 1
            ? `[0%] start: Starting local multi-burst D-InSAR (${totalBursts} bursts)`
            : "[0%] start: Starting local single-burst D-InSAR",
        ],
      }));
      try {
        // Persist inputs first so reloading project keeps them bound, and immediately sync React state.
        const updated = await updateInsarProjectRecipe({
          project_id: targetProjectId,
          local_burst_inputs: normalizedInputs,
        });
        if (activeProjectIdRef.current === targetProjectId) {
          applyInspection(updated);
        }
        const runResp = await insarRunLocalBurstIfg({
          project_id: targetProjectId,
          master_tiff: inputs.master_tiff.trim(),
          master_xml: inputs.master_xml.trim(),
          secondary_tiff: inputs.secondary_tiff.trim(),
          secondary_xml: inputs.secondary_xml.trim(),
          dem_path: inputs.dem_path?.trim() || null,
          master_eof: inputs.master_eof?.trim() || null,
          secondary_eof: inputs.secondary_eof?.trim() || null,
          multilook_range: mlRange,
          multilook_azimuth: mlAzimuth,
          write_rslc: writeRslc,
          goldstein_enabled: goldsteinEnabled,
          goldstein_alpha_mode: goldsteinAlphaMode,
          goldstein_alpha: goldsteinAlpha,
          unwrap_method: unwrapMethod,
          unwrap_coherence_threshold: unwrapCohThresh,
          unwrap_min_component_pixels: unwrapMinPx,
          geocode_enabled: geocodeEnabled,
          geocode_resolution_deg: geocodeResDeg,
          extra_burst_pairs: normalizedExtra,
          subswath_groups: normalizedInputs.subswath_groups ?? [],
          esd_enabled: normalizedInputs.esd_enabled,
          overwrite: true,
        });
        const doneLine = `[100%] done: mean_coh=${runResp.qc_report.mean_coherence.toFixed(3)} Bperp=${runResp.qc_report.perp_baseline_m.toFixed(1)}m (${(runResp.qc_report.total_elapsed_ms / 1000).toFixed(2)}s)`;
        setBurstLogsByProject((prevMap) => {
          const prev = prevMap[targetProjectId] ?? [];
          const next = prev.slice();
          if (next.length > 0 && next[next.length - 1].startsWith("[100%] done:")) {
            next[next.length - 1] = doneLine;
            return { ...prevMap, [targetProjectId]: next };
          }
          return { ...prevMap, [targetProjectId]: [...next, doneLine] };
        });
        if (activeProjectIdRef.current === targetProjectId) {
          const refreshed = await inspectInsarProject({
            project_id: targetProjectId,
          });
          if (activeProjectIdRef.current === targetProjectId) {
            applyInspection(refreshed);
            setSelectedNodeId("l2_local_coreg_ifg");
            setMobilePane("viewport");
          }
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setBurstPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
        setBurstLogsByProject((prevMap) => ({
          ...prevMap,
          [targetProjectId]: [...(prevMap[targetProjectId] ?? []), `[error] ${msg}`],
        }));
        if (activeProjectIdRef.current === targetProjectId) {
          emitTopToast({ tone: "danger", text: msg });
        }
      } finally {
        setBurstRunningByProject((prev) => ({ ...prev, [targetProjectId]: false }));
      }
    },
    [applyInspection, canCallProjectApi, condaEnvPath, inspection],
  );

  useEffect(() => {
    if (!canCallProjectApi) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void subscribeLocalSbasProgress((evt) => {
      if (disposed || !evt.project_id) return;
      const line = `[${Math.round(evt.pct)}%] [${evt.pair_index + 1}/${evt.total_pairs}] ${evt.pair_slug} ${evt.stage}: ${evt.message}`;
      setSbasLogsByProject((prev) => ({
        ...prev,
        [evt.project_id]: [...(prev[evt.project_id] ?? []), line].slice(-300),
      }));
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [canCallProjectApi]);

  const handleUpdateLocalSbasInputs = useCallback(
    async (inputs: LocalSbasStackInputs): Promise<boolean> => {
      if (!canCallProjectApi || !inspection) return false;
      const targetProjectId = inspection.manifest.project_id;
      const myReqId = (sbasSaveReqIdByProjectRef.current[targetProjectId] ?? 0) + 1;
      sbasSaveReqIdByProjectRef.current[targetProjectId] = myReqId;
      invalidateSbasPreflight(targetProjectId);
      try {
        const next = await updateInsarProjectRecipe({
          project_id: targetProjectId,
          local_sbas_inputs: normalizeSbasInputsForBackend(inputs),
        });
        if (
          activeProjectIdRef.current === targetProjectId &&
          sbasSaveReqIdByProjectRef.current[targetProjectId] === myReqId
        ) {
          applyInspection(next);
        }
        return true;
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : String(err),
        });
        return false;
      }
    },
    [applyInspection, canCallProjectApi, inspection, invalidateSbasPreflight],
  );

  const handlePreflightLocalSbas = useCallback(
    async (inputs: LocalSbasStackInputs) => {
      if (!canCallProjectApi || !inspection) return;
      const targetProjectId = inspection.manifest.project_id;
      const sbasFamily = classifyLocalSbasInputFamily(inputs.epochs);
      if (sbasFamily === "mixed") {
        const msg = t("panels.insarWorkbench.sbasMixedInputsError");
        setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
        emitTopToast({ tone: "danger", text: msg });
        return;
      }
      const myReqId = (sbasPreflightReqIdByProjectRef.current[targetProjectId] ?? 0) + 1;
      sbasPreflightReqIdByProjectRef.current[targetProjectId] = myReqId;
      const myGen = sbasPreflightGenByProjectRef.current[targetProjectId] ?? 0;
      const ep = inspection.effective_params;
      const normalizedInputs = normalizeSbasInputsForBackend(inputs);
      const nisarRows = inputs.epochs.filter(
        (row) => (row.subswaths?.length ?? 0) === 0 && isNisarGslcH5Path(row.tiff_path),
      );
      setSbasPreflightBusyByProject((prev) => ({ ...prev, [targetProjectId]: true }));
      setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
      try {
        await updateInsarProjectRecipe({
          project_id: targetProjectId,
          local_sbas_inputs: normalizedInputs,
        });
        if (sbasFamily === "nisar_h5" && nisarRows.length >= 2) {
          const procOpts = extractNisarProcessingOptions(
            inspection.effective_params,
            inspection.manifest.param_overrides,
            "sbas",
            condaEnvPath,
          );
          const maxDt =
            typeof ep.max_temporal_baseline_days === "number" && ep.max_temporal_baseline_days > 0
              ? ep.max_temporal_baseline_days
              : 60;
          const kNearest =
            typeof ep.k_nearest === "number" && ep.k_nearest >= 1
              ? Math.trunc(ep.k_nearest)
              : 3;
          const networkPlan = planNisarSbasNetwork(
            nisarRows.map((row) => ({ path: row.tiff_path, date: row.date })),
            maxDt,
            kNearest,
          );
          const pairResults: NisarGslcPreflightResponse[] = [];
          if (networkPlan.pairs.length > 0) {
            for (const plannedPair of networkPlan.pairs) {
              const pairResp = await preflightNisarGslcPair({
                project_id: targetProjectId,
                root_dir: inspection.manifest.root_dir,
                master_h5: plannedPair.referencePath,
                secondary_h5: plannedPair.secondaryPath,
                conda_env_path: procOpts.conda_env_path,
                frequency: procOpts.frequency,
                polarization: procOpts.polarization,
                aoi_wgs84_bbox: inspection.manifest.aoi_summary?.bbox_wgs84 ?? undefined,
              });
              pairResults.push(pairResp);
            }
          } else if (networkPlan.epochs.length >= 2) {
            const probeResp = await preflightNisarGslcPair({
              project_id: targetProjectId,
              root_dir: inspection.manifest.root_dir,
              master_h5: networkPlan.epochs[0].path,
              secondary_h5: networkPlan.epochs[1].path,
              conda_env_path: procOpts.conda_env_path,
              frequency: procOpts.frequency,
              polarization: procOpts.polarization,
              aoi_wgs84_bbox: inspection.manifest.aoi_summary?.bbox_wgs84 ?? undefined,
            });
            pairResults.push(probeResp);
          }
          if (
            activeProjectIdRef.current !== targetProjectId ||
            (sbasPreflightGenByProjectRef.current[targetProjectId] ?? 0) !== myGen ||
            sbasPreflightReqIdByProjectRef.current[targetProjectId] !== myReqId
          ) {
            return;
          }
          const first = pairResults[0];
          const bbox = inspection.manifest.aoi_summary?.bbox_wgs84;
          const subswathLabel = `NISAR-GSLC (EPSG:${first?.epsg ?? 0})`;
          const warnings = pairResults.flatMap((r) => r.warnings ?? []);
          let noPairsMsg: string | null = null;
          if (networkPlan.pairs.length === 0) {
            noPairsMsg = t("panels.insarWorkbench.sbasNoPairsFormedWarning", {
              maxDt: String(maxDt),
              k: String(kNearest),
            });
            warnings.push(noPairsMsg);
          }
          const resp: LocalSbasPreflightResponse = {
            plan: {
              epochs: networkPlan.epochs.map((epItem, idx) => ({
                index: idx,
                date: epItem.dateLabel,
                platform: "NISAR",
                subswath: subswathLabel,
                polarization: procOpts.polarization,
                pass_direction: first?.pass_direction ?? "UNKNOWN",
                burst_id: `nisar_ep_${idx}`,
                absolute_orbit: 0,
                orbit_source: "NISAR_GSLC_EMBEDDED",
                lines: first?.overlap_height ?? 0,
                samples: first?.overlap_width ?? 0,
                dt_to_ref_days: epItem.dtToRefDays,
                bperp_to_ref_m: 0,
              })),
              pairs: networkPlan.pairs.map((plannedPair, idx) => {
                const pairResp = pairResults[idx];
                return {
                  pair_index: idx,
                  reference_index: plannedPair.referenceIndex,
                  secondary_index: plannedPair.secondaryIndex,
                  reference_date: plannedPair.referenceDate,
                  secondary_date: plannedPair.secondaryDate,
                  temporal_baseline_days:
                    pairResp?.temporal_baseline_days ?? plannedPair.temporalBaselineDays,
                  perp_baseline_m: 0,
                  pair_slug: `${plannedPair.referenceDate}_${plannedPair.secondaryDate}`,
                  hyp3_stem: `NISAR_${plannedPair.referenceDate}_${plannedPair.secondaryDate}`,
                  is_mst_edge: plannedPair.secondaryIndex === plannedPair.referenceIndex + 1,
                };
              }),
              reference_epoch_index: 0,
              connected_components: networkPlan.connectedComponents,
              target_grid: {
                west_deg: bbox?.[0] ?? 0,
                north_deg: bbox?.[3] ?? 0,
                width: first?.overlap_width ?? 0,
                height: first?.overlap_height ?? 0,
                resolution_deg: 0,
              },
              dem_source: "nisar_gslc_utm",
              warnings,
            },
            output_dir_preview: `${inspection.manifest.root_dir}/work/nisar_sbas`,
          };
          setSbasPreflightResultByProject((prev) => ({ ...prev, [targetProjectId]: resp }));
          if (noPairsMsg) {
            setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: noPairsMsg }));
          }
          setSelectedNodeId("l1_baseline_plan");
          setMobilePane("viewport");
          return;
        }
        const resp = await insarPreflightLocalSbasStack({
          project_id: targetProjectId,
          epochs: normalizedInputs.epochs.filter(isCompleteLocalSbasEpoch),
          dem_path: inputs.dem_path?.trim() || null,
          max_temporal_baseline_days:
            typeof ep.max_temporal_baseline_days === "number" ? ep.max_temporal_baseline_days : 60,
          max_perp_baseline_m:
            typeof ep.max_perp_baseline_m === "number" ? ep.max_perp_baseline_m : 200,
          k_nearest: typeof ep.k_nearest === "number" ? ep.k_nearest : 3,
          unwrap_method: typeof ep.unwrap_method === "string" ? ep.unwrap_method : "mcf",
          coherence_threshold:
            typeof ep.coherence_threshold === "number" ? ep.coherence_threshold : 0.25,
          multilook_range: typeof ep.multilook_range === "number" ? ep.multilook_range : 10,
          multilook_azimuth: typeof ep.multilook_azimuth === "number" ? ep.multilook_azimuth : 2,
          geocode_resolution_deg:
            typeof ep.geocode_resolution_deg === "number" ? ep.geocode_resolution_deg : undefined,
          esd_enabled: inputs.esd_enabled ?? undefined,
          seam_blend_mode: inputs.seam_blend_mode ?? undefined,
          seam_feather_half_width_px: inputs.seam_feather_half_width_px ?? undefined,
        });
        if (
          activeProjectIdRef.current !== targetProjectId ||
          (sbasPreflightGenByProjectRef.current[targetProjectId] ?? 0) !== myGen ||
          sbasPreflightReqIdByProjectRef.current[targetProjectId] !== myReqId
        ) {
          return;
        }
        setSbasPreflightResultByProject((prev) => ({ ...prev, [targetProjectId]: resp }));
        setSelectedNodeId("l1_baseline_plan");
        setMobilePane("viewport");
      } catch (err) {
        if (
          activeProjectIdRef.current !== targetProjectId ||
          (sbasPreflightGenByProjectRef.current[targetProjectId] ?? 0) !== myGen ||
          sbasPreflightReqIdByProjectRef.current[targetProjectId] !== myReqId
        ) {
          return;
        }
        const msg = err instanceof Error ? err.message : String(err);
        setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
        emitTopToast({ tone: "danger", text: msg });
      } finally {
        if (sbasPreflightReqIdByProjectRef.current[targetProjectId] === myReqId) {
          setSbasPreflightBusyByProject((prev) => ({ ...prev, [targetProjectId]: false }));
        }
      }
    },
    [canCallProjectApi, condaEnvPath, inspection, t],
  );

  const handleRunLocalSbas = useCallback(
    async (inputs: LocalSbasStackInputs) => {
      if (!canCallProjectApi || !inspection) return;
      const targetProjectId = inspection.manifest.project_id;
      const sbasFamily = classifyLocalSbasInputFamily(inputs.epochs);
      if (sbasFamily === "mixed") {
        const msg = t("panels.insarWorkbench.sbasMixedInputsError");
        setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
        setSbasLogsByProject((prev) => ({
          ...prev,
          [targetProjectId]: [...(prev[targetProjectId] ?? []), `[error] ${msg}`],
        }));
        emitTopToast({ tone: "danger", text: msg });
        return;
      }
      const ep = inspection.effective_params;
      const normalizedInputs = normalizeSbasInputsForBackend(inputs);
      const nisarH5Paths = inputs.epochs
        .filter((row) => (row.subswaths?.length ?? 0) === 0 && isNisarGslcH5Path(row.tiff_path))
        .map((row) => row.tiff_path.trim());
      if (sbasFamily === "nisar_h5" && nisarH5Paths.length >= 2) {
        const streamingOpts = extractNisarStreamingOptions(
          inspection.effective_params,
          inspection.manifest.param_overrides,
        );
        const procOpts = extractNisarProcessingOptions(
          inspection.effective_params,
          inspection.manifest.param_overrides,
          "sbas",
          condaEnvPath,
        );
        setSbasRunningByProject((prev) => ({ ...prev, [targetProjectId]: true }));
        setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
        activeNisarRunByProjectRef.current[targetProjectId] = "sbas";
        setSbasLogsByProject((prev) => ({
          ...prev,
          [targetProjectId]: ["[0%] start: Starting NISAR L2 GSLC SBAS stack"],
        }));
        try {
          await updateInsarProjectRecipe({
            project_id: targetProjectId,
            local_sbas_inputs: normalizedInputs,
          });
          const resp = await runNisarGslcSbas({
            project_id: targetProjectId,
            root_dir: inspection.manifest.root_dir,
            epoch_h5_paths: nisarH5Paths,
            aoi_wgs84_bbox: inspection.manifest.aoi_summary?.bbox_wgs84 ?? undefined,
            max_temporal_baseline_days:
              typeof ep.max_temporal_baseline_days === "number" ? ep.max_temporal_baseline_days : 60,
            k_nearest: typeof ep.k_nearest === "number" ? ep.k_nearest : 3,
            resume_skip_valid: true,
            ...procOpts,
            ...streamingOpts,
          });
          setSbasLogsByProject((prev) => ({
            ...prev,
            [targetProjectId]: [
              ...(prev[targetProjectId] ?? []),
              `[100%] done: ${resp.pair_count} pairs (completed=${resp.completed_pairs}, resumed=${resp.resumed_pairs})`,
            ],
          }));
          if (activeProjectIdRef.current === targetProjectId) {
            const refreshed = await inspectInsarProject({ project_id: targetProjectId });
            if (activeProjectIdRef.current === targetProjectId) {
              applyInspection(refreshed);
              setSelectedNodeId("l2_local_ifg_stack");
              setMobilePane("viewport");
            }
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
          setSbasLogsByProject((prev) => ({
            ...prev,
            [targetProjectId]: [...(prev[targetProjectId] ?? []), `[error] ${msg}`],
          }));
          if (activeProjectIdRef.current === targetProjectId) {
            emitTopToast({ tone: "danger", text: msg });
          }
        } finally {
          activeNisarRunByProjectRef.current[targetProjectId] = null;
          setSbasRunningByProject((prev) => ({ ...prev, [targetProjectId]: false }));
        }
        return;
      }
      setSbasRunningByProject((prev) => ({ ...prev, [targetProjectId]: true }));
      setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: null }));
      setSbasLogsByProject((prev) => ({
        ...prev,
        [targetProjectId]: ["[0%] start: Starting local multi-epoch SBAS stack"],
      }));
      try {
        await updateInsarProjectRecipe({
          project_id: targetProjectId,
          local_sbas_inputs: inputs,
        });
        const resp = await insarRunLocalSbasStack({
          project_id: targetProjectId,
          epochs: inputs.epochs.filter(isCompleteLocalSbasEpoch),
          dem_path: inputs.dem_path?.trim() || null,
          max_temporal_baseline_days:
            typeof ep.max_temporal_baseline_days === "number" ? ep.max_temporal_baseline_days : 60,
          max_perp_baseline_m:
            typeof ep.max_perp_baseline_m === "number" ? ep.max_perp_baseline_m : 200,
          k_nearest: typeof ep.k_nearest === "number" ? ep.k_nearest : 3,
          unwrap_method: typeof ep.unwrap_method === "string" ? ep.unwrap_method : "mcf",
          coherence_threshold:
            typeof ep.coherence_threshold === "number" ? ep.coherence_threshold : 0.25,
          multilook_range: typeof ep.multilook_range === "number" ? ep.multilook_range : 10,
          multilook_azimuth: typeof ep.multilook_azimuth === "number" ? ep.multilook_azimuth : 2,
          geocode_resolution_deg:
            typeof ep.geocode_resolution_deg === "number" ? ep.geocode_resolution_deg : undefined,
          esd_enabled: inputs.esd_enabled ?? undefined,
          seam_blend_mode: inputs.seam_blend_mode ?? undefined,
          seam_feather_half_width_px: inputs.seam_feather_half_width_px ?? undefined,
          resume_skip_valid: true,
        });
        setSbasLogsByProject((prev) => ({
          ...prev,
          [targetProjectId]: [
            ...(prev[targetProjectId] ?? []),
            `[100%] done: ${resp.report.pair_count} pairs (completed=${resp.report.completed_pairs}, resumed=${resp.report.resumed_pairs}) in ${(resp.report.total_elapsed_ms / 1000).toFixed(2)}s`,
          ],
        }));
        if (activeProjectIdRef.current === targetProjectId) {
          const refreshed = await inspectInsarProject({ project_id: targetProjectId });
          if (activeProjectIdRef.current === targetProjectId) {
            applyInspection(refreshed);
            setSelectedNodeId("l2_local_ifg_stack");
            setMobilePane("viewport");
          }
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setSbasPreflightErrorByProject((prev) => ({ ...prev, [targetProjectId]: msg }));
        setSbasLogsByProject((prev) => ({
          ...prev,
          [targetProjectId]: [...(prev[targetProjectId] ?? []), `[error] ${msg}`],
        }));
        if (activeProjectIdRef.current === targetProjectId) {
          emitTopToast({ tone: "danger", text: msg });
        }
      } finally {
        setSbasRunningByProject((prev) => ({ ...prev, [targetProjectId]: false }));
      }
    },
    [applyInspection, canCallProjectApi, condaEnvPath, inspection, t],
  );

  const handleCancelLocalBurst = useCallback(async () => {
    if (!canCallProjectApi || !inspection) return;
    if (activeNisarRunByProjectRef.current[inspection.manifest.project_id] !== "pair") return;
    try {
      await cancelNisarGslcJob({
        project_id: inspection.manifest.project_id,
        root_dir: inspection.manifest.root_dir,
      });
    } catch {
      // Cooperative cancel; ignore race if run already ended.
    }
  }, [canCallProjectApi, inspection]);

  const handleCancelLocalSbas = useCallback(async () => {
    if (!canCallProjectApi || !inspection) return;
    try {
      if (activeNisarRunByProjectRef.current[inspection.manifest.project_id] === "sbas") {
        await cancelNisarGslcJob({
          project_id: inspection.manifest.project_id,
          root_dir: inspection.manifest.root_dir,
        });
      } else {
        await insarCancelLocalSbasStack({ project_id: inspection.manifest.project_id });
      }
    } catch {
      // Cooperative cancel; ignore race if run already ended.
    }
  }, [canCallProjectApi, inspection]);

  const handleOpenDir = useCallback(
    (targetPath: string) => {
      if (!canCallProjectApi || !inspection) return;
      void openInsarProjectDir({
        project_id: inspection.manifest.project_id,
        target_path: targetPath || null,
      }).catch((err) => {
        emitTopToast({
          tone: "danger",
          text:
            err instanceof Error
              ? err.message
              : t("panels.insarWorkbench.openDirError"),
        });
      });
    },
    [canCallProjectApi, inspection, t],
  );

  const activeRecipe = inspection?.recipe ?? null;
  const activeNode = useMemo(() => {
    if (!activeRecipe) return null;
    return (
      activeRecipe.nodes.find((n) => n.node_id === selectedNodeId) ??
      activeRecipe.nodes[0] ??
      null
    );
  }, [activeRecipe, selectedNodeId]);

  const isCloudJobsNodeSelected =
    activeNode?.node_id === "l2_hyp3_cloud_jobs" ||
    activeNode?.node_id === "l2_hyp3_single_pair";
  useEffect(() => {
    onCloudJobsNodeActiveChange?.(active && isCloudJobsNodeSelected);
    return () => {
      onCloudJobsNodeActiveChange?.(false);
    };
  }, [active, isCloudJobsNodeSelected, onCloudJobsNodeActiveChange]);

  const effectiveQcReports = useMemo<StageQcReport[]>(() => {
    if (!inspection) return [];
    const byNode = new Map<string, StageQcReport>();
    for (const rep of inspection.qc_reports) {
      byNode.set(rep.node_id, rep);
    }

    const mapStageStatus = (raw: string): StageQcStatus | null => {
      switch (raw) {
        case "completed":
          return "pass";
        case "skipped_cached":
          return "cached";
        case "skipped_disabled":
        case "skipped":
          return "skipped";
        case "failed":
          return "block";
        case "running":
          return "running";
        default:
          return null;
      }
    };

    const recipe = inspection.recipe;
    const nodeLayerById = new Map(recipe.nodes.map((n) => [n.node_id, n.layer] as const));

    for (const rec of stageRecords) {
      const mapped = mapStageStatus(rec.status);
      if (!mapped) continue;
      const existing = byNode.get(rec.step);
      const layer = existing?.layer ?? nodeLayerById.get(rec.step);
      if (!layer) continue;
      if (!existing || existing.status === "pending") {
        byNode.set(rec.step, {
          node_id: rec.step,
          layer,
          status: mapped,
          stale_due_to_override: existing?.stale_due_to_override ?? false,
          metrics: existing?.metrics ?? {},
          warnings: existing?.warnings ?? [],
          info_notes: existing?.info_notes,
          blocking_error: existing?.blocking_error ?? null,
          evidence_paths: existing?.evidence_paths ?? [],
          duration_ms: rec.duration_ms ?? existing?.duration_ms ?? null,
          fingerprint: existing?.fingerprint ?? null,
        });
      }
    }

    const isLocalBurst = inspection.manifest.active_recipe_id === "sop_01_local_dinsar";
    const isPlanned =
      !isLocalBurst &&
      inspection.manifest.active_recipe_id !== "sop_02_local_sbas" &&
      recipe.engine_support_state === "planned_l2";
    const linkedWs =
      inspection.manifest.linked_mintpy_workspace_dir?.trim() || workspaceDir?.trim() || "";
    const postQc = byNode.get("post_process");
    const hasCompletedMintpyState =
      Boolean(linkedWs) &&
      (hasResults ||
        pipelineState === "completed" ||
        postQc?.status === "pass" ||
        postQc?.status === "warn" ||
        postQc?.status === "cached");

    if (hasCompletedMintpyState && !isPlanned && !isLocalBurst) {
      for (const node of recipe.nodes) {
        const existing = byNode.get(node.node_id);
        if (!existing || existing.status === "pending") {
          const hydratedStatus: StageQcStatus =
            node.node_id === "post_process" ? "pass" : "cached";
          byNode.set(node.node_id, {
            node_id: node.node_id,
            layer: existing?.layer ?? node.layer,
            status: hydratedStatus,
            stale_due_to_override: existing?.stale_due_to_override ?? false,
            metrics: {
              ...(existing?.metrics ?? {}),
              external_linked: true,
            },
            warnings: existing?.warnings ?? [],
            info_notes: existing?.info_notes ?? [t("panels.insarPipeline.statusExternalCompleted")],
            blocking_error: existing?.blocking_error ?? null,
            evidence_paths: existing?.evidence_paths ?? [],
            duration_ms: existing?.duration_ms ?? null,
            fingerprint: existing?.fingerprint ?? null,
          });
        }
      }
    }

    return Array.from(byNode.values());
  }, [hasResults, inspection, pipelineState, stageRecords, t, workspaceDir]);

  const staleNodeIds = useMemo(() => {
    if (!activeRecipe || !inspection) return new Set<string>();
    return computePipelineNodeStaleSet(
      activeRecipe,
      inspection.manifest.param_overrides,
      effectiveQcReports,
    );
  }, [activeRecipe, effectiveQcReports, inspection]);

  const activeQcReport = useMemo(() => {
    if (!activeNode) return null;
    return effectiveQcReports.find((r) => r.node_id === activeNode.node_id) ?? null;
  }, [activeNode, effectiveQcReports]);

  // STRICTLY bound to manifest.linked_manifest_id — never silently fall back to availableStacks[0].
  const linkedStack = useMemo(() => {
    const mid = inspection?.manifest.linked_manifest_id;
    if (!mid) return null;
    return availableStacks.find((st) => st.stack_id === mid) ?? null;
  }, [availableStacks, inspection?.manifest.linked_manifest_id]);

  const handleSwitchToHyp3Cloud = useCallback(() => {
    if (!inspection) return;
    if (
      inspection.recipe.allowed_l2_engines.some((o) => o.engine === "hyp3_cloud")
    ) {
      void handleSelectL2Engine("hyp3_cloud");
    } else {
      void handleSelectRecipe("sop_03_hyp3_mintpy_sbas");
    }
  }, [handleSelectL2Engine, handleSelectRecipe, inspection]);

  const activeProjectId = inspection?.manifest.project_id ?? null;
  const activeBurstRunning = activeProjectId ? Boolean(burstRunningByProject[activeProjectId]) : false;
  const activeBurstPreflightBusy = activeProjectId
    ? Boolean(burstPreflightBusyByProject[activeProjectId])
    : false;
  const activeBurstPreflightResult = activeProjectId
    ? (burstPreflightResultByProject[activeProjectId] ?? null)
    : null;
  const activeBurstPreflightError = activeProjectId
    ? (burstPreflightErrorByProject[activeProjectId] ?? null)
    : null;
  const activeBurstLogs = activeProjectId ? (burstLogsByProject[activeProjectId] ?? []) : [];
  const activeSbasRunning = activeProjectId ? Boolean(sbasRunningByProject[activeProjectId]) : false;
  const activeSbasPreflightBusy = activeProjectId
    ? Boolean(sbasPreflightBusyByProject[activeProjectId])
    : false;
  const activeSbasPreflightResult = activeProjectId
    ? (sbasPreflightResultByProject[activeProjectId] ?? null)
    : null;
  const activeSbasPreflightError = activeProjectId
    ? (sbasPreflightErrorByProject[activeProjectId] ?? null)
    : null;
  const activeSbasLogs = activeProjectId ? (sbasLogsByProject[activeProjectId] ?? []) : [];

  const isSop01Local = inspection?.manifest.active_recipe_id === "sop_01_local_dinsar";
  const isSop02Local = inspection?.manifest.active_recipe_id === "sop_02_local_sbas";
  const isSop05Hyp3Dinsar = inspection?.manifest.active_recipe_id === "sop_05_hyp3_dinsar";
  const isNisarBurstInputs =
    isNisarGslcH5Path(inspection?.manifest.local_burst_inputs?.master_tiff) &&
    isNisarGslcH5Path(inspection?.manifest.local_burst_inputs?.secondary_tiff);
  const hasBoundBurstInputs =
    isNisarBurstInputs ||
    Boolean(
      inspection?.manifest.local_burst_inputs?.master_tiff?.trim() &&
        inspection?.manifest.local_burst_inputs?.master_xml?.trim() &&
        inspection?.manifest.local_burst_inputs?.secondary_tiff?.trim() &&
        inspection?.manifest.local_burst_inputs?.secondary_xml?.trim(),
    );
  const hasBoundSbasInputs =
    (inspection?.manifest.local_sbas_inputs?.epochs ?? []).filter(
      isCompleteSbasEpochOrNisarH5,
    ).length >= 2;

  const hasBoundSource = Boolean(
    inspection?.manifest.linked_manifest_id?.trim() ||
      inspection?.manifest.linked_mintpy_workspace_dir?.trim(),
  );

  const sbasStackQc = useMemo(() => {
    if (!isSop02Local || !inspection) return null;
    return inspection.qc_reports.find((r) => r.node_id === "l2_local_ifg_stack") ?? null;
  }, [inspection, isSop02Local]);
  const sbasStackPairCount =
    typeof sbasStackQc?.metrics?.pair_count === "number" ? sbasStackQc.metrics.pair_count : 0;
  const sbasStackReady = Boolean(
    sbasStackQc &&
      (sbasStackQc.status === "pass" || sbasStackQc.status === "warn" || sbasStackQc.status === "cached") &&
      !sbasStackQc.stale_due_to_override &&
      sbasStackPairCount > 0,
  );
  const canRunSop02L3Mintpy = Boolean(
    isSop02Local &&
      inspection &&
      mintpyReady &&
      hasBoundSource &&
      pipelineState !== "running",
  );
  const prefersSop02MintpyRun = Boolean(
    isSop02Local &&
      activeNode?.layer === "L3" &&
      sbasStackReady &&
      canRunSop02L3Mintpy,
  );

  const canRunCurrentPipeline = isSop05Hyp3Dinsar
    ? false
    : isSop01Local
      ? Boolean(inspection) && hasBoundBurstInputs && !activeBurstRunning
      : isSop02Local
        ? Boolean(inspection) &&
          !activeSbasRunning &&
          pipelineState !== "running" &&
          (prefersSop02MintpyRun || hasBoundSbasInputs || (sbasStackReady && canRunSop02L3Mintpy))
        : Boolean(inspection) &&
          inspection?.recipe.engine_support_state === "executable" &&
          mintpyReady &&
          hasBoundSource &&
          pipelineState !== "running";

  const selectedEngineOption = activeRecipe?.allowed_l2_engines.find(
    (o) => o.engine === (inspection?.manifest.active_l2_engine ?? activeRecipe.default_l2_engine),
  );
  const isPlannedEngine = Boolean(
    !isSop01Local &&
      !isSop02Local &&
      (selectedEngineOption?.support_state === "planned_l2" ||
        activeRecipe?.engine_support_state === "planned_l2"),
  );

  const activeSbasNetworkPlan = useMemo<SbasNetworkPlan | null>(() => {
    if (activeSbasPreflightResult?.plan) return activeSbasPreflightResult.plan;
    if (!isSop02Local || !inspection) return null;
    const nodeQc =
      inspection.qc_reports.find((r) => r.node_id === "l1_baseline_plan") ??
      inspection.qc_reports.find((r) => r.node_id === "l2_local_ifg_stack");
    const raw = nodeQc?.metrics?.sbas_network;
    if (raw && typeof raw === "object" && "epochs" in raw && "pairs" in raw) {
      return raw as SbasNetworkPlan;
    }
    return null;
  }, [activeSbasPreflightResult, inspection, isSop02Local]);

  const isCurrentNodePlanned = Boolean(
    activeNode && (isPlannedEngine || activeQcReport?.status === "planned"),
  );

  const localBurstCoregQc = useMemo(() => {
    if (!isSop01Local || !inspection) return null;
    return inspection.qc_reports.find((r) => r.node_id === "l2_local_coreg_ifg") ?? null;
  }, [inspection, isSop01Local]);

  const buildLocalBurstOverlayFromInspection = useCallback(
    (
      targetInsp: InsarProjectInspection | null,
      layerKind: "los_displacement" | "wrapped_phase" | "coherence" = "los_displacement",
    ): InsarMapOverlayLayer | null => {
      if (!targetInsp) return null;
      const coregQc = targetInsp.qc_reports.find((r) => r.node_id === "l2_local_coreg_ifg") ?? null;
      if (!coregQc) return null;
      const m = coregQc.metrics;
      const pngKey =
        layerKind === "wrapped_phase"
          ? "map_overlay_phase_3857_data_url"
          : layerKind === "coherence"
            ? "map_overlay_coh_3857_data_url"
            : "map_overlay_los_3857_data_url";
      const png = typeof m[pngKey] === "string" ? (m[pngKey] as string) : null;
      const bbox = Array.isArray(m.geocoded_wgs84_bbox)
        ? (m.geocoded_wgs84_bbox as number[])
        : null;
      if (!png || !bbox) return null;
      const refLl = Array.isArray(m.reference_latlon) ? (m.reference_latlon as number[]) : null;
      const suffix =
        layerKind === "wrapped_phase"
          ? "Wrapped Phase (rad)"
          : layerKind === "coherence"
            ? "Coherence"
            : "LOS (mm)";
      const pairQcPath =
        coregQc.evidence_paths.find((p) => /[\\/]burst_ifg_qc\.json$/i.test(p)) ??
        coregQc.evidence_paths.find((p) => /[\\/]03_Ifg_Stacks[\\/]/i.test(p)) ??
        null;
      const pairDir = pairQcPath ? pairQcPath.replace(/[\\/][^\\/]+$/, "") : null;
      const sep = pairDir && pairDir.includes("\\") && !pairDir.includes("/") ? "\\" : "/";
      const hasLosProduct =
        layerKind === "los_displacement" &&
        pairDir !== null &&
        typeof m.map_overlay_los_3857_data_url === "string";

      return buildInsarMapOverlayFromLocalBurst({
        projectId: targetInsp.manifest.project_id,
        title: `${targetInsp.manifest.name} · ${suffix}`,
        workspaceDir: targetInsp.manifest.root_dir,
        pngDataUrl: png,
        wgs84Bbox: bbox,
        layerKind,
        p98AbsMm:
          layerKind === "los_displacement"
            ? typeof m.los_robust_clip_abs_mm === "number" &&
              Number.isFinite(m.los_robust_clip_abs_mm)
              ? m.los_robust_clip_abs_mm
              : typeof m.los_p98_abs_mm === "number" && Number.isFinite(m.los_p98_abs_mm)
                ? m.los_p98_abs_mm
                : null
            : null,
        minMm:
          layerKind === "los_displacement" && typeof m.los_min_mm === "number"
            ? m.los_min_mm
            : null,
        maxMm:
          layerKind === "los_displacement" && typeof m.los_max_mm === "number"
            ? m.los_max_mm
            : null,
        meanMm:
          layerKind === "los_displacement" && typeof m.los_mean_mm === "number"
            ? m.los_mean_mm
            : null,
        referenceLat: refLl ? refLl[0] : null,
        referenceLon: refLl ? refLl[1] : null,
        deformationTifPath: hasLosProduct ? `${pairDir}${sep}los_displacement_wgs84.tif` : null,
        coherenceTifPath: pairDir ? `${pairDir}${sep}coherence_wgs84.tif` : null,
      });
    },
    [],
  );

  const handlePushLocalBurstOverlay = useMemo(() => {
    if (!isSop01Local || !onPushLocalBurstToMap || !inspection || !localBurstCoregQc) {
      return undefined;
    }
    const previewLayer = buildLocalBurstOverlayFromInspection(inspection, "los_displacement");
    if (!previewLayer) return undefined;
    return () => {
      onPushLocalBurstToMap(previewLayer);
    };
  }, [
    buildLocalBurstOverlayFromInspection,
    inspection,
    isSop01Local,
    localBurstCoregQc,
    onPushLocalBurstToMap,
  ]);

  useEffect(() => {
    if (!canCallProjectApi) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void subscribeInsarProjectUpdated((evt) => {
      if (disposed || !evt.project_id) return;
      if (evt.reason === "created") {
        void refreshProjectListAndActive(evt.project_id);
        return;
      }
      if (activeProjectIdRef.current !== evt.project_id) return;
      void inspectInsarProject({ project_id: evt.project_id })
        .then((next) => {
          if (!disposed && activeProjectIdRef.current === evt.project_id) {
            applyInspection(next);
          }
        })
        .catch(() => undefined);
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [applyInspection, canCallProjectApi, refreshProjectListAndActive]);

  useEffect(() => {
    if (!canCallProjectApi) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void subscribeInsarMapOverlayReady((evt) => {
      if (disposed || !evt.project_id) return;
      if (activeProjectIdRef.current !== evt.project_id) return;
      if (evt.source_kind === "local_burst_dinsar") {
        if (!onPushLocalBurstToMap) return;
        const requestedLayer =
          evt.layer_kind === "wrapped_phase" || evt.layer_kind === "coherence"
            ? evt.layer_kind
            : "los_displacement";
        // Always fetch fresh inspection on overlay-ready to avoid stale closure race
        // right after a local D-InSAR run finishes, and NEVER fall back to MintPy.
        void inspectInsarProject({ project_id: evt.project_id })
          .then((fresh) => {
            if (disposed || activeProjectIdRef.current !== evt.project_id) return;
            applyInspection(fresh);
            const layer = buildLocalBurstOverlayFromInspection(fresh, requestedLayer);
            if (layer) {
              onPushLocalBurstToMap(layer);
            }
          })
          .catch(() => undefined);
        return;
      }
      if (evt.source_kind === "remote_hpc" || evt.source_kind === "remote_hpc_pullback") {
        void inspectInsarProject({ project_id: evt.project_id })
          .then((fresh) => {
            if (disposed || activeProjectIdRef.current !== evt.project_id || !fresh) return;
            applyInspection(fresh);
            const allRuns = [
              ...(fresh.manifest.recent_runs ?? []),
              ...(fresh.manifest.runs ?? []),
            ];
            const matchedRun = evt.run_id
              ? allRuns.find((r) => r.run_id === evt.run_id)
              : allRuns[allRuns.length - 1];
            const quicklookPath =
              evt.quicklook_path ||
              matchedRun?.map_overlay_png_path ||
              matchedRun?.preview_png_path ||
              null;
            const bboxWgs84 =
              evt.bbox_wgs84 ??
              matchedRun?.map_overlay_bounds_latlon ??
              fresh.manifest.aoi_summary?.bbox_wgs84 ??
              null;
            if (quicklookPath) {
              const rawRid = evt.run_id?.replace(/^remote_/, "") ?? "";
              const manifestStackId =
                fresh.manifest.linked_manifest_id?.startsWith("remote_hpc:") &&
                (!rawRid || fresh.manifest.linked_manifest_id.endsWith(`:${rawRid}`))
                  ? fresh.manifest.linked_manifest_id
                  : null;
              const resolvedStackId = evt.stack_id ?? manifestStackId ?? evt.run_id ?? "remote";
              registerRemotePullbackLayer({
                projectId: evt.project_id,
                stackId: resolvedStackId,
                runId: evt.run_id ?? null,
                quicklookPath,
                bboxWgs84,
                productKind: evt.layer_kind,
              });
            }
          })
          .catch(() => undefined);
        return;
      }
      if (evt.source_kind === "local_sbas_mintpy") {
        // [R3-3 / R4-1] Refresh project inspection and push MintPy overlay
        // after hydration; NEVER push if inspectInsarProject fails or returns null.
        void inspectInsarProject({ project_id: evt.project_id })
          .then(async (fresh) => {
            if (disposed || activeProjectIdRef.current !== evt.project_id || !fresh) return;
            applyInspection(fresh);
            await onRequestPushToMap?.(fresh.manifest.linked_mintpy_workspace_dir ?? null);
          })
          .catch(() => undefined);
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [
    applyInspection,
    buildLocalBurstOverlayFromInspection,
    canCallProjectApi,
    onPushLocalBurstToMap,
    onRequestPushToMap,
  ]);

  const totalOverridesCount = Object.keys(inspection?.manifest.param_overrides ?? {}).length;

  return (
    <div
      data-testid="insar-standard-workbench"
      className="flex flex-1 min-w-0 flex-col h-full overflow-hidden bg-sp-surface text-sp-text"
    >
      {/* Single 44px Unified Topbar */}
      <InsarWorkbenchTopbar
        assetExplorerOpen={assetExplorerOpen}
        onToggleAssetExplorer={() => setAssetExplorerOpen((prev) => !prev)}
        projects={projects}
        activeProjectId={inspection?.manifest.project_id ?? null}
        onSelectProject={(id) => void handleSelectProject(id)}
        onRequestCreateProject={() => {
          setCreateProjectError(null);
          setCreateDialogOpen(true);
        }}
        availableRecipes={inspection?.available_recipes ?? []}
        activeRecipeId={inspection?.manifest.active_recipe_id ?? null}
        onSelectRecipe={(id) => void handleSelectRecipe(id)}
        activeL2Engine={inspection?.manifest.active_l2_engine ?? null}
        activeRecipeEngineState={
          selectedEngineOption?.support_state ?? activeRecipe?.engine_support_state ?? null
        }
        viewMode="workbench"
        onChangeViewMode={(mode) => {
          if (mode === "classic_steps") onSwitchToClassicStep();
        }}
        workflowFamily={workflowFamily}
        onChangeWorkflowFamily={onChangeWorkflowFamily}
        earthdataReady={earthdataReady}
        creditsSummary={creditsSummary}
        mintpyReady={mintpyReady}
        mintpyLabel={mintpyLabel}
        assistantOpen={assistantOpen}
        onToggleAssistant={onToggleAssistant}
        onOpenAccountSettings={onOpenAccountSettings}
        onOpenRuntimeSettings={onOpenRuntimeSettings}
        backgroundJobStatus={backgroundJobStatus}
      />

      {/* L1 -> L2 -> L3 Flat Segmented Pipeline Strip */}
      <InsarStructuredPipeline
        recipe={activeRecipe}
        activeL2Engine={inspection?.manifest.active_l2_engine ?? null}
        onSelectL2Engine={(eng) => void handleSelectL2Engine(eng)}
        qcReports={effectiveQcReports}
        staleNodeIds={staleNodeIds}
        selectedNodeId={activeNode?.node_id ?? null}
        onSelectNode={(nid) => setSelectedNodeId(nid)}
        runningPipeline={
          isSop01Local
            ? activeBurstRunning
            : isSop02Local
              ? activeSbasRunning || pipelineState === "running"
              : pipelineState === "running"
        }
        canCancelPipeline={(!isSop01Local || isNisarBurstInputs) && !isSop05Hyp3Dinsar}
        hideRunPipelineButton={isSop05Hyp3Dinsar}
        onRunPipeline={() => {
          if (!inspection || isSop05Hyp3Dinsar) return;
          if (isSop01Local && inspection.manifest.local_burst_inputs) {
            void handleRunLocalBurst(inspection.manifest.local_burst_inputs);
            return;
          }
          if (isSop02Local) {
            if ((prefersSop02MintpyRun || (sbasStackReady && !hasBoundSbasInputs)) && onRequestRunPipeline) {
              onRequestRunPipeline(
                inspection.effective_params,
                inspection.manifest.linked_mintpy_workspace_dir ?? null,
                inspection.manifest.linked_manifest_id ?? null,
              );
              return;
            }
            if (inspection.manifest.local_sbas_inputs) {
              void handleRunLocalSbas(inspection.manifest.local_sbas_inputs);
              return;
            }
          }
          if (!onRequestRunPipeline) return;
          onRequestRunPipeline(
            inspection.effective_params,
            inspection.manifest.linked_mintpy_workspace_dir ?? null,
            inspection.manifest.linked_manifest_id ?? null,
          );
        }}
        onCancelPipeline={() => {
          if (isSop01Local) {
            if (activeBurstRunning) {
              void handleCancelLocalBurst();
            }
            return;
          }
          if (isSop02Local && activeSbasRunning) {
            void handleCancelLocalSbas();
            return;
          }
          if (!onRequestCancelPipeline) return;
          onRequestCancelPipeline(
            inspection?.manifest.linked_mintpy_workspace_dir ?? workspaceDir,
          );
        }}
        canRunPipeline={canRunCurrentPipeline}
        totalOverridesCount={totalOverridesCount}
      />

      {/* Compact <1080px Inspector | Viewport Switch */}
      {inspection && (
        <div className="min-[1080px]:hidden shrink-0 border-b border-sp-divider bg-sp-canvas/50 px-3 py-1 flex items-center gap-2 text-xs">
          <button
            type="button"
            data-testid="insar-mobile-tab-inspector"
            onClick={() => setMobilePane("inspector")}
            className={cn(
              "h-6 rounded-sp-sm px-2.5 font-medium cursor-pointer",
              mobilePane === "inspector"
                ? "bg-sp-surface text-sp-text border border-sp-line"
                : "text-sp-text-secondary",
            )}
          >
            {t("panels.insarWorkbench.mobileTabInspector")}
          </button>
          <button
            type="button"
            data-testid="insar-mobile-tab-viewport"
            onClick={() => setMobilePane("viewport")}
            className={cn(
              "h-6 rounded-sp-sm px-2.5 font-medium cursor-pointer",
              mobilePane === "viewport"
                ? "bg-sp-surface text-sp-text border border-sp-line"
                : "text-sp-text-secondary",
            )}
          >
            {t("panels.insarWorkbench.mobileTabViewport")}
          </button>
        </div>
      )}

      {/* Main 3-Pane Split Body */}
      <div className="relative flex-1 min-h-0 flex overflow-hidden">
        <InsarAssetExplorer
          open={assetExplorerOpen}
          onClose={() => setAssetExplorerOpen(false)}
          manifest={inspection?.manifest ?? null}
          assets={inspection?.assets ?? null}
          availableRecipes={inspection?.available_recipes ?? []}
          availableStacks={availableStacks}
          selectedAssetId={selectedAssetId}
          onSelectAsset={handleSelectAsset}
          compareMode={compareMode}
          onToggleCompareMode={handleToggleCompareMode}
          selectedCompareRunIds={selectedCompareRunIds}
          onToggleCompareRunId={handleToggleCompareRunId}
          onOpenProjectDir={handleOpenDir}
          onCreateProject={handleCreateProject}
          onAdoptProject={handleAdoptProject}
          createDialogOpen={createDialogOpen}
          onSetCreateDialogOpen={setCreateDialogOpen}
          creatingProject={creatingProject}
          createProjectError={createProjectError}
        />

        {!inspection ? (
          <main
            data-testid="insar-workbench-empty-state"
            className="flex-1 min-w-0 h-full overflow-y-auto flex items-center justify-center p-6 bg-sp-canvas/30"
          >
            <div className="w-full max-w-md rounded-sp-lg border border-sp-line bg-sp-surface px-6 py-7 text-center shadow-xs">
              <div className="mx-auto mb-4 flex h-11 w-11 items-center justify-center rounded-sp-md border border-sp-line bg-sp-canvas text-sp-text-secondary">
                <Layers className="h-5 w-5" strokeWidth={1.75} />
              </div>
              <h2 className="text-sm font-semibold text-sp-text">
                {t("panels.insarWorkbench.emptyStateTitle")}
              </h2>
              <p className="mt-2 text-xs leading-relaxed text-sp-text-secondary">
                {t("panels.insarWorkbench.emptyStateDesc")}
              </p>
              <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
                <button
                  type="button"
                  data-testid="insar-empty-create-project-btn"
                  onClick={() => {
                    setCreateProjectError(null);
                    setCreateDialogOpen(true);
                  }}
                  className="eo-settings-btn-primary h-8 px-3.5 text-xs whitespace-nowrap inline-flex items-center gap-1.5"
                >
                  <FolderPlus className="h-3.5 w-3.5 shrink-0" />
                  <span>{t("panels.insarWorkbench.createAdoptProject")}</span>
                </button>
                {onOpenLocalHyp3DinsarPair && (
                  <button
                    type="button"
                    data-testid="insar-open-hyp3-pair-btn"
                    onClick={() => setDinsarImportOpen((prev) => !prev)}
                    className="eo-settings-btn-secondary h-8 px-3.5 text-xs whitespace-nowrap inline-flex items-center gap-1.5"
                  >
                    <FolderOpen className="h-3.5 w-3.5 shrink-0" />
                    <span>{t("panels.hyp3.openLocalHyp3PairBtn")}</span>
                  </button>
                )}
                <button
                  type="button"
                  data-testid="insar-empty-open-steps-btn"
                  onClick={() => onSwitchToClassicStep()}
                  className="eo-settings-btn-secondary h-8 px-3.5 text-xs whitespace-nowrap inline-flex items-center gap-1.5"
                >
                  <span>{t("panels.insarWorkbench.openDetailStepBtn")}</span>
                  <ArrowRight className="h-3.5 w-3.5 shrink-0" />
                </button>
              </div>
              {dinsarImportOpen && onOpenLocalHyp3DinsarPair && (
                <div
                  data-testid="insar-open-hyp3-pair-panel"
                  className="mt-4 rounded-sp-md border border-sp-line bg-sp-canvas p-3 text-left space-y-2"
                >
                  <input
                    type="text"
                    data-testid="insar-open-hyp3-pair-input"
                    value={dinsarImportPath}
                    onChange={(e) => setDinsarImportPath(e.target.value)}
                    placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                    className="eo-settings-input h-8 w-full px-2.5 font-mono text-xs"
                  />
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        data-testid="insar-open-hyp3-pair-browse-folder-btn"
                        disabled={openingLocalHyp3Pair}
                        onClick={async () => {
                          if (!isTauriDesktopHost()) return;
                          const picked = await pickDirectory(t("panels.hyp3.openLocalHyp3PairBtn"));
                          if (picked?.ok && picked.path) {
                            setDinsarImportPath(picked.path);
                            void onOpenLocalHyp3DinsarPair(picked.path);
                          }
                        }}
                        className="eo-settings-btn-secondary h-7 px-2 text-xs"
                      >
                        {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                      </button>
                      <button
                        type="button"
                        data-testid="insar-open-hyp3-pair-browse-zip-btn"
                        disabled={openingLocalHyp3Pair}
                        onClick={async () => {
                          if (!isTauriDesktopHost()) return;
                          const picked = await pickOpenFile(
                            t("panels.hyp3.openLocalHyp3PairBtn"),
                            ["zip"],
                          );
                          if (picked?.ok && picked.path) {
                            setDinsarImportPath(picked.path);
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
                      data-testid="insar-open-hyp3-pair-submit-btn"
                      disabled={openingLocalHyp3Pair || !dinsarImportPath.trim()}
                      onClick={() => void onOpenLocalHyp3DinsarPair(dinsarImportPath.trim())}
                      className="eo-settings-btn-primary h-7 px-3 text-xs disabled:opacity-45"
                    >
                      {openingLocalHyp3Pair && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                      <span>{t("panels.hyp3.openLocalHyp3PairSubmit")}</span>
                    </button>
                  </div>
                </div>
              )}
            </div>
          </main>
        ) : (
          <>
        {/* Desktop >=1080px shows Inspector + Viewport side by side; <1080px switches cleanly */}
        <div
          className={cn(
            "min-[1080px]:flex h-full shrink-0",
            mobilePane === "inspector" ? "flex flex-1 min-[1080px]:flex-none" : "hidden",
          )}
        >
          <InsarNodeInspector
            key={activeProjectId ?? "none"}
            projectId={activeProjectId}
            recipe={activeRecipe}
            node={activeNode}
            activeL2Engine={inspection?.manifest.active_l2_engine ?? null}
            qcReport={activeQcReport}
            isStale={activeNode ? staleNodeIds.has(activeNode.node_id) : false}
            paramOverrides={inspection?.manifest.param_overrides ?? {}}
            effectiveParams={inspection?.effective_params ?? {}}
            onUpdateParam={(k, v) => void handleUpdateParam(k, v)}
            onResetSopDefaults={() => void handleResetSopDefaults()}
            onSwitchToHyp3Cloud={handleSwitchToHyp3Cloud}
            onOpenClassicStep={(step) => onSwitchToClassicStep(step)}
            onOpenEvidenceDir={handleOpenDir}
            onDiagnoseError={onDiagnoseError}
            onInterpretResults={onInterpretResults}
            onLocalQcDiagnose={onTriggerLocalQcDiagnose}
            onLocalL2Orchestrate={onTriggerLocalL2Orchestrate}
            modeQuality={modeQuality}
            availableStacks={availableStacks}
            linkedManifestId={inspection?.manifest.linked_manifest_id ?? null}
            linkedWorkspaceDir={inspection?.manifest.linked_mintpy_workspace_dir ?? null}
            onBindStack={(mid) => void handleBindStack(mid)}
            onBindWorkspace={(ws) => void handleBindWorkspace(ws)}
            onImportLocalDir={onRequestImportLocalDir}
            onVerifyBoundStack={
              linkedStack && onRequestVerifyStack
                ? () => onRequestVerifyStack(linkedStack.stack_id)
                : undefined
            }
            onPrepareBoundWorkspace={
              linkedStack && onRequestPrepareWorkspace
                ? () => onRequestPrepareWorkspace(linkedStack.stack_id)
                : undefined
            }
            localBurstInputs={inspection?.manifest.local_burst_inputs ?? null}
            onUpdateLocalBurstInputs={(inp) => handleUpdateLocalBurstInputs(inp)}
            onPreflightLocalBurst={handlePreflightLocalBurst}
            localBurstPreflightResult={activeBurstPreflightResult}
            localBurstPreflightError={activeBurstPreflightError}
            localBurstPreflightBusy={activeBurstPreflightBusy}
            onRunLocalBurst={handleRunLocalBurst}
            localBurstRunning={activeBurstRunning}
            localSbasInputs={inspection?.manifest.local_sbas_inputs ?? null}
            onUpdateLocalSbasInputs={(inp) => handleUpdateLocalSbasInputs(inp)}
            onPreflightLocalSbas={handlePreflightLocalSbas}
            localSbasPreflightResult={activeSbasPreflightResult}
            localSbasPreflightError={activeSbasPreflightError}
            localSbasPreflightBusy={activeSbasPreflightBusy}
            onRunLocalSbas={handleRunLocalSbas}
            onCancelLocalSbas={handleCancelLocalSbas}
            localSbasRunning={activeSbasRunning}
            mintpyRunning={pipelineState === "running"}
            projectRoot={inspection?.manifest.root_dir ?? null}
            projectAoiBbox={inspection?.manifest.aoi_summary?.bbox_wgs84 ?? null}
            activeRecipeId={inspection?.manifest.active_recipe_id ?? null}
            remoteComputeBinding={inspection?.manifest.remote_compute_binding ?? null}
            onOpenLocalHyp3DinsarPair={onOpenLocalHyp3DinsarPair}
            openingLocalHyp3Pair={openingLocalHyp3Pair}
            activeDinsarPair={activeDinsarPair}
            onReopenActiveDinsarMap={onReopenActiveDinsarMap}
            onRemotePullbackComplete={(receipt: RemotePullbackLandReceipt) => {
              if (activeProjectId) {
                void inspectInsarProject({ project_id: activeProjectId })
                  .then((fresh) => {
                    if (activeProjectIdRef.current === activeProjectId) {
                      applyInspection(fresh);
                    }
                  })
                  .catch(() => undefined);
              }
              setMobilePane("viewport");
              emitTopToast({
                tone: "success",
                text:
                  receipt.quicklook_png_paths.length > 0
                    ? t("panels.insarRemote.pullbackDoneNotice", {
                        files: String(receipt.verified_files.length),
                        size: formatBytesCompact(receipt.total_bytes),
                      })
                    : t("panels.insarRemote.pullbackNoQuicklookNotice", {
                        files: String(receipt.verified_files.length),
                        size: formatBytesCompact(receipt.total_bytes),
                      }),
              });
            }}
          />
        </div>

        <div
          className={cn(
            "min-[1080px]:flex flex-1 min-w-0 h-full flex-col overflow-hidden",
            mobilePane === "viewport" ? "flex" : "hidden",
          )}
        >
          <InsarSyncedViewport
            active={active && (isDesktopViewport || mobilePane === "viewport")}
            activeNodeId={activeNode?.node_id ?? null}
            activeRecipeId={inspection?.manifest.active_recipe_id ?? null}
            localBurstQcReport={localBurstCoregQc}
            sbasNetworkPlan={activeSbasNetworkPlan}
            isPlannedNode={isCurrentNodePlanned}
            onSwitchToHyp3Cloud={handleSwitchToHyp3Cloud}
            compareMode={compareMode}
            runs={inspection?.manifest.runs ?? []}
            selectedCompareRunIds={selectedCompareRunIds}
            scenes={scenes}
            projectAoiBbox={inspection?.manifest.aoi_summary?.bbox_wgs84 ?? null}
            pairingNetwork={pairingNetwork}
            linkedStack={linkedStack}
            linkedWorkspaceDir={inspection?.manifest.linked_mintpy_workspace_dir ?? null}
            jobsPanelNode={jobsPanelNode}
            modeQuality={modeQuality}
            hasResults={hasResults}
            resultMeta={resultMeta}
            overviewPreviewDataUrl={overviewPreviewDataUrl}
            overviewStats={overviewStats}
            velocityColormap={velocityColormap}
            velocityMinSpatialCoh={velocityMinSpatialCoh}
            velocityVabsOverride={velocityVabsOverride}
            velocityStretchMode={velocityStretchMode}
            velocityVminOverride={velocityVminOverride}
            velocityVmaxOverride={velocityVmaxOverride}
            requestedVelocityColormap={requestedVelocityColormap}
            requestedVelocityStretchMode={requestedVelocityStretchMode}
            requestedVelocityVabsOverride={requestedVelocityVabsOverride}
            requestedVelocityVminOverride={requestedVelocityVminOverride}
            requestedVelocityVmaxOverride={requestedVelocityVmaxOverride}
            condaEnvPath={condaEnvPath}
            referenceLat={referenceLat}
            referenceLon={referenceLon}
            activeVelocityFile={activeVelocityFile}
            deformationTifPath={deformationTifPath}
            onChangeVelocityDisplay={onChangeVelocityDisplay}
            logs={
              isSop01Local
                ? activeBurstLogs
                : isSop02Local && activeNode?.layer !== "L3" && activeSbasLogs.length > 0
                  ? activeSbasLogs
                  : isSop02Local && logsTail.length === 0 && activeSbasLogs.length > 0
                    ? activeSbasLogs
                    : isPlannedEngine
                      ? []
                      : logsTail
            }
            logsByStep={isSop01Local ? [] : isPlannedEngine ? [] : logsByStep}
            logEmptyLabel={
              isPlannedEngine
                ? t("panels.insarWorkbench.plannedLogEmpty")
                : isSop01Local && activeBurstLogs.length === 0
                  ? localBurstCoregQc &&
                    (localBurstCoregQc.status === "pass" ||
                      localBurstCoregQc.status === "warn" ||
                      localBurstCoregQc.status === "cached")
                    ? t("panels.insarWorkbench.localLoadedNoLiveLog")
                    : t("panels.insarWorkbench.plannedLogEmpty")
                  : isSop02Local && activeSbasLogs.length === 0 && logsTail.length === 0
                    ? sbasStackReady
                      ? t("panels.insarWorkbench.sbasCompletedLogSummary", {
                          pairs: String(sbasStackPairCount),
                        })
                      : t("panels.insarWorkbench.sbasIdleLogEmpty")
                    : undefined
            }
            workspaceDir={isPlannedEngine ? null : workspaceDir}
            onOpenClassicStep={(step) => onSwitchToClassicStep(step)}
            onInterpretResults={onInterpretResults}
            onPushToMap={isSop01Local ? handlePushLocalBurstOverlay : onRequestPushToMap}
            activeDinsarPair={activeDinsarPair}
            onOpenLocalHyp3DinsarPair={onOpenLocalHyp3DinsarPair}
            openingLocalHyp3Pair={openingLocalHyp3Pair}
            onReopenActiveDinsarMap={onReopenActiveDinsarMap}
          />
        </div>
          </>
        )}
      </div>
    </div>
  );
}
