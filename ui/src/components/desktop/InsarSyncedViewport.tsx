import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Bot,
  CheckCircle2,
  Download,
  FolderOpen,
  Layers,
  Loader2,
  Map as MapIcon,
  Share2,
  X,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { revealLocalFile } from "@/lib/bridge";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import {
  canExportInsarQgisBundle,
  exportInsarQgisBundle,
  type MintpyGeotiffExporter,
} from "@/lib/insarQgisExportActions";
import type { InsarMapOverlayLayer } from "@/lib/insarMapOverlay";
import type { QgisExportResponse, QgisInteropInvoker } from "@/lib/qgisInteropClient";
import {
  buildBaselineNetworkFromIfgStack,
  buildBaselineNetworkFromSbasPlan,
  formatSanitizedDirDisplay,
  summarizeStackLayerCompleteness,
  type StackLayerKey,
} from "@/lib/insarPipelineFormatting";
import { InsarMapPreview } from "./InsarMapPreview";
import { InsarBaselineNetworkChart } from "./InsarBaselineNetworkChart";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import { InsarLogDrawer } from "./InsarLogDrawer";
import { InsarRunCompareView } from "./InsarRunCompareView";
import { InsarVelocityColorbar } from "./InsarVelocityColorbar";
import { InsarBurstColorbar, type InsarBurstColorbarMode } from "./InsarBurstColorbar";
import { ColormapPickerPopover } from "./ColormapPickerPopover";
import { StretchRangeControl } from "./StretchRangeControl";
import {
  getColormapPolarityInfo,
  normalizeVelocityColormap,
  type InsarStretchMode,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";
import {
  isTauriDesktopHost,
  pickDirectory,
  pickOpenFile,
  type SceneRow,
} from "@/lib/bridge";
import type { Hyp3DinsarPairResult } from "@/shell/api/insarDinsar";
import type { Hyp3TrackedJob } from "@/shell/api/hyp3";
import type { InsarBaselineNetwork } from "@/lib/insarBaselinePlot";
import type { IfgStackSummary } from "@/shell/api/ifgManifest";
import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import type {
  InsarProjectRunEntry,
  InsarSopRecipeId,
  SbasNetworkPlan,
  StageQcReport,
} from "@/shell/api/insarProject";

const STACK_LAYER_LABEL_KEYS: Record<StackLayerKey, MessageKey> = {
  unw_phase: "panels.hyp3.stackLayerUnwPhase",
  corr: "panels.hyp3.stackLayerCorr",
  dem: "panels.hyp3.stackLayerDem",
  lv_theta: "panels.hyp3.stackLayerLvTheta",
  conncomp: "panels.hyp3.stackLayerConncomp",
};

function isSafePngDataUrl(raw: string | null | undefined): boolean {
  if (!raw) return false;
  return /^data:image\/png;base64,[A-Za-z0-9+/=]+$/.test(raw.trim());
}

function formatStatNum(val: number | null | undefined, digits = 2): string {
  return typeof val === "number" && Number.isFinite(val) ? val.toFixed(digits) : "—";
}

export interface InsarViewportVelocityStats {
  min_mm_yr?: number | null;
  max_mm_yr?: number | null;
  mean_mm_yr?: number | null;
  p95_abs_mm_yr?: number | null;
  sigma_mad_mm_yr?: number | null;
  display_vabs_mm_yr?: number | null;
  display_vmin_mm_yr?: number | null;
  display_vmax_mm_yr?: number | null;
  stretch_mode?: InsarStretchMode | string | null;
  p98_abs_mm_yr?: number | null;
  vabs_applied_mm_yr?: number | null;
  vabs_override_mm_yr?: number | null;
  full_valid_pixels?: number | null;
  valid_sampled_pixels?: number | null;
  applied_min_spatial_coh?: number | null;
  applied_max_velocity_std_mm_yr?: number | null;
  filter_relaxed?: boolean;
}

export interface InsarVelocityDisplayPatch {
  colormap?: InsarVelocityColormap;
  minSpatialCoh?: number;
  vabsOverrideMmYr?: number | null;
  stretchMode?: InsarStretchMode;
  vminOverrideMmYr?: number | null;
  vmaxOverrideMmYr?: number | null;
}

export interface InsarSyncedViewportProps {
  active?: boolean;
  activeNodeId: string | null;
  activeRecipeId?: InsarSopRecipeId | null;
  localBurstQcReport?: StageQcReport | null;
  sbasNetworkPlan?: SbasNetworkPlan | null;
  isPlannedNode?: boolean;
  onSwitchToHyp3Cloud?: () => void;
  compareMode: boolean;
  runs: readonly InsarProjectRunEntry[];
  selectedCompareRunIds: readonly string[];
  scenes: readonly SceneRow[];
  projectAoiBbox?: readonly number[] | null;
  pairingNetwork: InsarBaselineNetwork | null;
  linkedStack: IfgStackSummary | null;
  linkedWorkspaceDir?: string | null;
  jobsPanelNode: React.ReactNode;
  modeQuality?: InsarModeQualityVerdict | null;
  hasResults: boolean;
  resultMeta: string | null;
  overviewPreviewDataUrl?: string | null;
  overviewStats?: InsarViewportVelocityStats | null;
  velocityColormap?: InsarVelocityColormap;
  velocityMinSpatialCoh?: number;
  velocityVabsOverride?: number | null;
  velocityStretchMode?: InsarStretchMode;
  velocityVminOverride?: number | null;
  velocityVmaxOverride?: number | null;
  onChangeVelocityDisplay?: (patch: InsarVelocityDisplayPatch) => void;
  logs: readonly string[];
  logsByStep?: ReadonlyArray<{ step: string; line: string }>;
  logEmptyLabel?: string;
  workspaceDir: string | null;
  onOpenClassicStep: (step: "01" | "02" | "03" | "04" | "05") => void;
  onInterpretResults?: () => void;
  onPushToMap?: () => void;
  activeDinsarPair?: Hyp3DinsarPairResult | null;
  onOpenLocalHyp3DinsarPair?: (inputPath: string) => void | Promise<void>;
  openingLocalHyp3Pair?: boolean;
  onReopenActiveDinsarMap?: () => void;
  trackedJobs?: readonly Hyp3TrackedJob[];
  /** Optional QGIS bundle export provenance & dependency hooks. */
  condaEnvPath?: string | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
  activeVelocityFile?: string | null;
  deformationTifPath?: string | null;
  coherenceTifPath?: string | null;
  requestedVelocityColormap?: InsarVelocityColormap;
  requestedVelocityStretchMode?: InsarStretchMode;
  requestedVelocityVabsOverride?: number | null;
  requestedVelocityVminOverride?: number | null;
  requestedVelocityVmaxOverride?: number | null;
  qgisInvoker?: QgisInteropInvoker;
  mintpyExporter?: MintpyGeotiffExporter;
  onRevealExportPath?: (
    path: string,
  ) =>
    | Promise<{ ok: boolean; error?: string | null } | void>
    | { ok: boolean; error?: string | null }
    | void;
}

/**
 * Right synced viewport canvas that projects real map footprints, baseline
 * networks, 5-layer stack completeness, run comparisons, and velocity QC
 * summaries for the currently focused node or selected assets, with a docked
 * sanitized InsarLogDrawer at the bottom.
 */
export function InsarSyncedViewport({
  active = true,
  activeNodeId,
  activeRecipeId = null,
  localBurstQcReport = null,
  sbasNetworkPlan = null,
  isPlannedNode = false,
  onSwitchToHyp3Cloud,
  compareMode,
  runs,
  selectedCompareRunIds,
  scenes,
  projectAoiBbox = null,
  pairingNetwork,
  linkedStack,
  linkedWorkspaceDir = null,
  jobsPanelNode,
  modeQuality = null,
  hasResults,
  resultMeta,
  overviewPreviewDataUrl = null,
  overviewStats = null,
  velocityColormap = "roma",
  velocityMinSpatialCoh = 0.4,
  velocityVabsOverride = null,
  velocityStretchMode = "auto",
  velocityVminOverride = null,
  velocityVmaxOverride = null,
  onChangeVelocityDisplay,
  logs,
  logsByStep,
  logEmptyLabel,
  workspaceDir,
  onOpenClassicStep,
  onInterpretResults,
  onPushToMap,
  activeDinsarPair = null,
  onOpenLocalHyp3DinsarPair,
  openingLocalHyp3Pair = false,
  onReopenActiveDinsarMap,
  condaEnvPath = null,
  referenceLat = null,
  referenceLon = null,
  activeVelocityFile = null,
  deformationTifPath = null,
  coherenceTifPath = null,
  requestedVelocityColormap,
  requestedVelocityStretchMode,
  requestedVelocityVabsOverride,
  requestedVelocityVminOverride,
  requestedVelocityVmaxOverride,
  qgisInvoker,
  mintpyExporter,
  onRevealExportPath,
}: InsarSyncedViewportProps) {
  const { t } = useI18n();
  const [l1View, setL1View] = useState<"map" | "baseline">("map");
  const [dinsarViewportPath, setDinsarViewportPath] = useState("");
  const [burstPreviewLayer, setBurstPreviewLayer] = useState<InsarBurstColorbarMode>("phase");
  const [logDrawerExpanded, setLogDrawerExpanded] = useState(false);
  const [qgisPending, setQgisPending] = useState(false);
  const [qgisError, setQgisError] = useState<string | null>(null);
  const [qgisResult, setQgisResult] = useState<QgisExportResponse | null>(null);
  const showQgisSpinner = useDelayedFlag(qgisPending, 300, 300);
  const qgisGenRef = useRef(0);

  const effectiveWorkspace = linkedWorkspaceDir?.trim() || workspaceDir?.trim() || null;

  useEffect(() => {
    qgisGenRef.current += 1;
    setQgisPending(false);
    setQgisError(null);
    setQgisResult(null);
    return () => {
      qgisGenRef.current += 1;
    };
  }, [effectiveWorkspace]);

  const latestRunWithPreview = [...runs]
    .reverse()
    .find((r) => isSafePngDataUrl(r.preview_png_data_url));
  const velocityPreviewSrc = isSafePngDataUrl(overviewPreviewDataUrl)
    ? overviewPreviewDataUrl!.trim()
    : latestRunWithPreview?.preview_png_data_url?.trim() ?? null;
  const effectiveStats: InsarViewportVelocityStats | null =
    overviewStats ??
    (latestRunWithPreview ? latestRunWithPreview.metrics : null);

  const viewportQgisLayer = useMemo<InsarMapOverlayLayer | null>(() => {
    if (!hasResults || !effectiveWorkspace) return null;
    const effColormap = normalizeVelocityColormap(
      requestedVelocityColormap ?? velocityColormap,
    );
    const effMode: InsarStretchMode =
      requestedVelocityStretchMode !== undefined
        ? requestedVelocityStretchMode
        : velocityStretchMode === "asymmetric"
          ? "asymmetric"
          : velocityStretchMode === "symmetric" || velocityVabsOverride !== null
            ? "symmetric"
            : effectiveStats?.stretch_mode === "asymmetric"
              ? "asymmetric"
              : effectiveStats?.stretch_mode === "symmetric"
                ? "symmetric"
                : "auto";
    const effAutoP98 =
      effectiveStats?.p98_abs_mm_yr != null &&
      Number.isFinite(effectiveStats.p98_abs_mm_yr) &&
      effectiveStats.p98_abs_mm_yr > 0
        ? effectiveStats.p98_abs_mm_yr
        : 20;
    const effVabs =
      effMode === "symmetric"
        ? (requestedVelocityVabsOverride !== undefined
            ? requestedVelocityVabsOverride
            : velocityVabsOverride)
        : null;
    const effVmin =
      effMode === "asymmetric"
        ? (requestedVelocityVminOverride !== undefined
            ? requestedVelocityVminOverride
            : (velocityVminOverride ?? effectiveStats?.display_vmin_mm_yr ?? null))
        : null;
    const effVmax =
      effMode === "asymmetric"
        ? (requestedVelocityVmaxOverride !== undefined
            ? requestedVelocityVmaxOverride
            : (velocityVmaxOverride ?? effectiveStats?.display_vmax_mm_yr ?? null))
        : null;
    const title = linkedStack?.name?.trim() || "InSAR LOS Velocity";
    return {
      id: `insar-viewport:${linkedStack?.stack_id || title}`,
      stackId: linkedStack?.stack_id ?? null,
      title,
      workspaceDir: effectiveWorkspace,
      condaEnvPath,
      deformationTifPath,
      coherenceTifPath,
      pngDataUrl: velocityPreviewSrc || "",
      boundsWgs84: { west: 0, south: 0, east: 1, north: 1 },
      nativeCrsEpsg: linkedStack?.crs_epsg ?? null,
      overlayCrs: "native",
      alignmentMode: "native_bounds",
      alignmentError: null,
      visible: true,
      opacity: 0.85,
      unit: "mm/yr",
      colormap: effColormap,
      minSpatialCoh: velocityMinSpatialCoh,
      vabsOverrideMmYr: effVabs,
      stretchMode: effMode,
      vminMmYr: effVmin,
      vmaxMmYr: effVmax,
      p98AbsMmYr: effMode === "auto" ? effAutoP98 : (effVabs ?? effAutoP98),
      minMmYr: effectiveStats?.min_mm_yr ?? null,
      maxMmYr: effectiveStats?.max_mm_yr ?? null,
      meanMmYr: effectiveStats?.mean_mm_yr ?? null,
      validPixelCount:
        effectiveStats?.full_valid_pixels ?? effectiveStats?.valid_sampled_pixels ?? null,
      referenceLat,
      referenceLon,
      referenceDate: null,
      dates: [],
      provenance: {
        stackName: title,
        sourceKind: linkedStack?.source_kind || "hyp3",
        engine: "MintPy",
        engineVersion: null,
        gdalVersion: null,
        algorithm: "SBAS",
        deramp: null,
        troposphere: null,
        topographicResidual: null,
        activeVelocityFile,
        timeseriesBaseSha8: null,
        createdAt: new Date().toISOString(),
      },
    };
  }, [
    activeVelocityFile,
    coherenceTifPath,
    condaEnvPath,
    deformationTifPath,
    effectiveStats,
    effectiveWorkspace,
    hasResults,
    linkedStack,
    referenceLat,
    referenceLon,
    requestedVelocityColormap,
    requestedVelocityStretchMode,
    requestedVelocityVabsOverride,
    requestedVelocityVmaxOverride,
    requestedVelocityVminOverride,
    velocityColormap,
    velocityMinSpatialCoh,
    velocityPreviewSrc,
    velocityStretchMode,
    velocityVabsOverride,
    velocityVmaxOverride,
    velocityVminOverride,
  ]);
  const canExportQgis = Boolean(
    viewportQgisLayer && canExportInsarQgisBundle(viewportQgisLayer),
  );

  const handleExportQgis = async () => {
    if (!viewportQgisLayer || qgisPending || !canExportQgis) return;
    const gen = ++qgisGenRef.current;
    setQgisError(null);
    setQgisPending(true);
    try {
      const res = await exportInsarQgisBundle({
        layer: viewportQgisLayer,
        invoker: qgisInvoker,
        mintpyExporter,
      });
      if (qgisGenRef.current === gen) {
        setQgisResult(res);
      }
    } catch (err) {
      if (qgisGenRef.current === gen) {
        setQgisError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (qgisGenRef.current === gen) {
        setQgisPending(false);
      }
    }
  };

  const handleRevealQgisExport = async (targetPath: string) => {
    try {
      const res = onRevealExportPath
        ? await onRevealExportPath(targetPath)
        : await revealLocalFile(targetPath);
      if (res && typeof res === "object" && "ok" in res && !res.ok) {
        setQgisError(res.error || t("panels.hyp3.mapQgisExportErrorPrefix"));
      }
    } catch (err) {
      setQgisError(err instanceof Error ? err.message : String(err));
    }
  };

  const renderMainCanvas = () => {
    if (compareMode && selectedCompareRunIds.length >= 2) {
      return (
        <InsarRunCompareView
          runs={runs}
          selectedRunIds={selectedCompareRunIds}
        />
      );
    }

    // [P1 #5] Never leak stale L3 MintPy quality cards or previews under a Planned L2 node.
    if (isPlannedNode) {
      const isSop01UnwrapPlanned =
        activeRecipeId === "sop_01_local_dinsar" &&
        (activeNodeId === "l2_local_unwrap" || activeNodeId === "l3_dinsar_geocode_qc");
      return (
        <div
          data-testid="insar-viewport-planned-l2"
          className="flex-1 min-h-0 flex flex-col items-center justify-center gap-3 p-8 text-center bg-sp-surface"
        >
          <div className="flex h-10 w-10 items-center justify-center rounded-sp-md border border-dashed border-sp-line bg-sp-card text-sp-text-muted">
            <Layers className="h-5 w-5" strokeWidth={1.5} />
          </div>
          <div className="space-y-1 max-w-md">
            <h3 className="text-sm font-semibold text-sp-text">
              {t(
                isSop01UnwrapPlanned
                  ? "panels.insarWorkbench.plannedUnwrapTitle"
                  : "panels.insarWorkbench.plannedEngineTitle",
              )}
            </h3>
            <p className="text-xs text-sp-text-muted leading-relaxed">
              {t(
                isSop01UnwrapPlanned
                  ? "panels.insarWorkbench.plannedUnwrapNotice"
                  : "panels.insarWorkbench.plannedEngineNotice",
              )}
            </p>
          </div>
          {onSwitchToHyp3Cloud && (
            <button
              type="button"
              data-testid="insar-viewport-switch-to-hyp3-btn"
              onClick={onSwitchToHyp3Cloud}
              className="eo-settings-btn-primary h-7 px-3 text-xs whitespace-nowrap"
            >
              <span>{t("panels.insarWorkbench.switchToHyp3Btn")}</span>
              <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          )}
        </div>
      );
    }

    if (activeNodeId === "l2_hyp3_cloud_jobs" || activeNodeId === "l2_hyp3_single_pair") {
      return (
        <div
          data-testid="insar-viewport-cloud-jobs"
          className="flex-1 min-h-0 flex flex-col overflow-hidden"
        >
          {jobsPanelNode}
        </div>
      );
    }

    if (activeRecipeId === "sop_01_local_dinsar") {
      const m = localBurstQcReport?.metrics ?? {};
      const pickSafe = (key: string): string | null => {
        const raw = typeof m[key] === "string" ? (m[key] as string) : null;
        return isSafePngDataUrl(raw) ? raw!.trim() : null;
      };
      const wpSrc = pickSafe("wrapped_phase_preview_data_url");
      const filtSrc = pickSafe("filtered_phase_preview_data_url");
      const unwSrc = pickSafe("unwrapped_phase_preview_data_url");
      const losSrc = pickSafe("los_displacement_preview_data_url");
      const cohSrc = pickSafe("coherence_preview_data_url");
      const mapLosSrc = pickSafe("map_overlay_los_3857_data_url");
      const canPushLocalBurst = Boolean(
        onPushToMap && mapLosSrc && Array.isArray(m.geocoded_wgs84_bbox),
      );
      const hasBurstResult = Boolean(
        wpSrc || filtSrc || unwSrc || losSrc || cohSrc || typeof m.mean_coherence === "number",
      );
      const layerMap: Record<InsarBurstColorbarMode, string | null> = {
        phase: wpSrc,
        filtered: filtSrc,
        unwrapped: unwSrc,
        los_mm: losSrc,
        coherence: cohSrc,
      };
      const layerOrder: InsarBurstColorbarMode[] = [
        "phase",
        "filtered",
        "unwrapped",
        "los_mm",
        "coherence",
      ];
      const effectiveLayer: InsarBurstColorbarMode = layerMap[burstPreviewLayer]
        ? burstPreviewLayer
        : (layerOrder.find((id) => Boolean(layerMap[id])) ?? "phase");
      const activeSrc = layerMap[effectiveLayer];
      const meanCoh = typeof m.mean_coherence === "number" ? m.mean_coherence : null;
      const medianCoh = typeof m.median_coherence === "number" ? m.median_coherence : null;
      const p90Coh = typeof m.p90_coherence === "number" ? m.p90_coherence : null;
      const bperp = typeof m.perp_baseline_m === "number" ? m.perp_baseline_m : null;
      const btemp = typeof m.temporal_baseline_days === "number" ? m.temporal_baseline_days : null;
      const validRatio = typeof m.valid_pixel_ratio === "number" ? m.valid_pixel_ratio : null;
      const losP98 =
        typeof m.los_robust_clip_abs_mm === "number" && Number.isFinite(m.los_robust_clip_abs_mm)
          ? m.los_robust_clip_abs_mm
          : typeof m.los_p98_abs_mm === "number" && Number.isFinite(m.los_p98_abs_mm)
            ? m.los_p98_abs_mm
            : null;
      const demCoverageRatio =
        typeof m.dem_coverage_ratio === "number" && Number.isFinite(m.dem_coverage_ratio)
          ? m.dem_coverage_ratio
          : null;
      const wavelengthM =
        typeof m.radar_wavelength_m === "number" && Number.isFinite(m.radar_wavelength_m)
          ? m.radar_wavelength_m
          : null;
      const warnings = localBurstQcReport?.warnings ?? [];

      const burstTabs: Array<{
        id: InsarBurstColorbarMode;
        testId: string;
        labelKey: MessageKey;
        available: boolean;
      }> = [
        {
          id: "phase",
          testId: "insar-burst-preview-phase-btn",
          labelKey: "panels.insarWorkbench.burstTabWrappedPhase",
          available: Boolean(wpSrc),
        },
        {
          id: "filtered",
          testId: "insar-burst-preview-filt-btn",
          labelKey: "panels.insarWorkbench.burstTabFilteredPhase",
          available: Boolean(filtSrc),
        },
        {
          id: "unwrapped",
          testId: "insar-burst-preview-unw-btn",
          labelKey: "panels.insarWorkbench.burstTabUnwrappedPhase",
          available: Boolean(unwSrc),
        },
        {
          id: "los_mm",
          testId: "insar-burst-preview-los-btn",
          labelKey: "panels.insarWorkbench.burstTabLosMm",
          available: Boolean(losSrc),
        },
        {
          id: "coherence",
          testId: "insar-burst-preview-coh-btn",
          labelKey: "panels.insarWorkbench.burstTabCoherence",
          available: Boolean(cohSrc),
        },
      ];

      return (
        <div
          data-testid="insar-viewport-local-burst"
          className="flex-1 min-h-0 overflow-y-auto px-4 pt-2 pb-4 space-y-2 bg-sp-surface"
        >
          {hasBurstResult ? (
            <>
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider pb-1.5">
                <div
                  role="tablist"
                  className="inline-flex flex-wrap items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 text-xs gap-0.5"
                >
                  {burstTabs
                    .filter((tab) => tab.available)
                    .map((tab) => (
                      <button
                        key={tab.id}
                        type="button"
                        role="tab"
                        data-testid={tab.testId}
                        aria-selected={effectiveLayer === tab.id}
                        onClick={() => setBurstPreviewLayer(tab.id)}
                        className={cn(
                          "h-6 rounded-sp-sm px-2.5 cursor-pointer whitespace-nowrap",
                          effectiveLayer === tab.id
                            ? "bg-sp-surface font-medium text-sp-text"
                            : "text-sp-text-secondary hover:text-sp-text",
                        )}
                      >
                        {t(tab.labelKey)}
                      </button>
                    ))}
                </div>
                {canPushLocalBurst && (
                  <button
                    type="button"
                    data-testid="insar-push-to-map-btn"
                    onClick={() => onPushToMap?.()}
                    className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
                  >
                    <MapIcon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.pushToMapBtn")}</span>
                  </button>
                )}
              </div>

              {activeSrc && (
                <div className="rounded-sp-sm border border-sp-line bg-sp-card p-1.5">
                  <img
                    src={activeSrc}
                    data-testid="insar-burst-preview-img"
                    data-layer={effectiveLayer}
                    alt={t(
                      burstTabs.find((tab) => tab.id === effectiveLayer)?.labelKey ??
                        "panels.insarWorkbench.burstTabWrappedPhase",
                    )}
                    className={cn(
                      "w-full object-contain rounded-sp-sm border border-sp-divider bg-sp-canvas",
                      logDrawerExpanded ? "max-h-[210px]" : "max-h-[290px]",
                    )}
                  />
                  <InsarBurstColorbar
                    mode={effectiveLayer}
                    wavelengthM={wavelengthM}
                    losClipAbsMm={losP98}
                  />
                </div>
              )}

              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs tabular-nums">
                <div className="rounded-sp-sm bg-sp-card px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">
                    {t("panels.insarWorkbench.burstMetricMeanCoh")}
                  </div>
                  <div
                    data-testid="insar-burst-metric-mean-coh"
                    className="font-mono font-semibold text-sp-text mt-0.5"
                  >
                    {formatStatNum(meanCoh, 3)}
                  </div>
                </div>
                <div className="rounded-sp-sm bg-sp-card px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">
                    {t("panels.insarWorkbench.burstMetricMedianP90Coh")}
                  </div>
                  <div className="font-mono font-semibold text-sp-text mt-0.5">
                    {formatStatNum(medianCoh, 3)} / {formatStatNum(p90Coh, 3)}
                  </div>
                </div>
                <div className="rounded-sp-sm bg-sp-card px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">
                    {t("panels.insarWorkbench.burstMetricBaselines")}
                  </div>
                  <div className="font-mono font-semibold text-sp-text mt-0.5">
                    {formatStatNum(bperp, 1)} m / {formatStatNum(btemp, 1)} d
                  </div>
                </div>
                <div className="rounded-sp-sm bg-sp-card px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">
                    {t("panels.insarWorkbench.burstMetricValidRatio")}
                  </div>
                  <div className="font-mono font-semibold text-sp-text mt-0.5">
                    {validRatio !== null ? `${(validRatio * 100).toFixed(1)}%` : "—"}
                  </div>
                </div>
              </div>

              {warnings.length > 0 && (
                <div className="space-y-1.5" data-testid="insar-burst-warnings">
                  {warnings.map((w) => {
                    const localizeCode = (code: string): string => {
                      if (code === "NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED") {
                        return t("panels.insarWorkbench.burstWarningNoDem");
                      }
                      if (code === "MCF_FALLBACK_TO_QGFF") {
                        return t("panels.insarWorkbench.burstWarningMcfFallback");
                      }
                      if (code === "ESD_LOW_CONFIDENCE_SKIPPED") {
                        return t("panels.insarWorkbench.burstWarningEsdLowConfSkipped");
                      }
                      if (code === "SUBSWATH_SEAM_RESIDUAL_HIGH") {
                        return t("panels.insarWorkbench.burstWarningSeamResidualHigh");
                      }
                      if (code === "SUBSWATH_LOW_OVERLAP_COHERENCE") {
                        return t("panels.insarWorkbench.burstWarningSeamLowOverlap");
                      }
                      if (code === "SUBSWATH_POST_MERGE_RMSE_HIGH") {
                        return t("panels.insarWorkbench.burstWarningPostMergeRmseHigh");
                      }
                      if (code === "SBAS_STACK_SEAM_RESIDUAL_HIGH") {
                        return t("panels.insarWorkbench.sbasWarningSeamResidualHigh");
                      }
                      if (code === "SBAS_STACK_LOW_OVERLAP_PAIRS") {
                        return t("panels.insarWorkbench.sbasWarningLowOverlapPairs");
                      }
                      if (code === "SBAS_STACK_POST_MERGE_RMSE_HIGH") {
                        return t("panels.insarWorkbench.sbasWarningPostMergeRmseHigh");
                      }
                      if (code === "PARTIAL_DEM_COVERAGE") {
                        return demCoverageRatio !== null
                          ? t("panels.insarWorkbench.burstWarningPartialDemPct", {
                              pct: `${(demCoverageRatio <= 1 ? demCoverageRatio * 100 : demCoverageRatio).toFixed(1)}%`,
                            })
                          : t("panels.insarWorkbench.burstWarningPartialDem");
                      }
                      return code;
                    };
                    const pairMatch = /^(\d{8})_(\d{8}):\s*(.+)$/.exec(w.trim());
                    const label = pairMatch
                      ? `${pairMatch[1]}→${pairMatch[2]}: ${localizeCode(pairMatch[3].trim())}`
                      : localizeCode(w);
                    return (
                      <p
                        key={w}
                        className="rounded-sp-sm bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
                      >
                        {label}
                      </p>
                    );
                  })}
                </div>
              )}
            </>
          ) : (
            <div
              data-testid="insar-burst-ready-empty"
              className="flex h-full min-h-[240px] flex-col items-center justify-center gap-2 p-8 text-center"
            >
              <div className="flex h-10 w-10 items-center justify-center rounded-sp-md border border-sp-line bg-sp-card text-sp-text-secondary">
                <Layers className="h-5 w-5" strokeWidth={1.5} />
              </div>
              <h3 className="text-sm font-semibold text-sp-text">
                {t("panels.insarWorkbench.burstReadyTitle")}
              </h3>
              <p className="text-xs text-sp-text-muted max-w-md leading-relaxed">
                {t("panels.insarWorkbench.burstReadyHint")}
              </p>
            </div>
          )}
        </div>
      );
    }

    if (activeNodeId === "l1_baseline_plan" || activeNodeId === "l2_local_ifg_stack") {
      const sbasNet = buildBaselineNetworkFromSbasPlan(sbasNetworkPlan);
      return (
        <div
          data-testid="insar-viewport-sbas-network"
          className="flex-1 min-h-0 overflow-y-auto p-4 pb-6 space-y-3 bg-sp-surface"
        >
          <div className="flex items-center justify-between gap-2 border-b border-sp-divider pb-2">
            <h3 className="text-sm font-semibold text-sp-text">
              {t("panels.insarSop.sop02Label")}
            </h3>
            {sbasNetworkPlan && (
              <span className="text-xs font-mono text-sp-text-secondary tabular-nums">
                {t("panels.insarWorkbench.sbasNetworkSummary", {
                  epochs: String(sbasNetworkPlan.epochs.length),
                  pairs: String(sbasNetworkPlan.pairs.length),
                  comps: String(sbasNetworkPlan.connected_components),
                })}
              </span>
            )}
          </div>
          {sbasNet ? (
            <InsarBaselineNetworkChart network={sbasNet} framed={false} />
          ) : (
            <div className="flex h-64 items-center justify-center rounded-sp-sm border border-dashed border-sp-line bg-sp-card/40 px-6 text-center text-xs text-sp-text-muted">
              {t("panels.insarWorkbench.sbasEmptyNetworkHint")}
            </div>
          )}
        </div>
      );
    }

    if (
      activeNodeId === "l1_scene_pairing" ||
      activeNodeId === "l1_pair_select" ||
      activeNodeId === "l1_rslc_select" ||
      activeNodeId === "l1_rslc_pool"
    ) {
      return (
        <div
          data-testid="insar-viewport-l1"
          className="flex-1 min-h-0 flex flex-col overflow-hidden"
        >
          <div className="h-9 shrink-0 border-b border-sp-divider px-4 flex items-center justify-between gap-2 bg-sp-canvas/50">
            <div className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 text-xs">
              <button
                type="button"
                data-testid="insar-viewport-l1-map-btn"
                onClick={() => setL1View("map")}
                className={cn(
                  "inline-flex items-center gap-1 h-6 rounded-sp-sm px-2.5 whitespace-nowrap shrink-0 cursor-pointer",
                  l1View === "map"
                    ? "bg-sp-surface font-medium text-sp-text"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                <MapIcon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.viewportFootprintMap")}</span>
              </button>
              <button
                type="button"
                data-testid="insar-viewport-l1-baseline-btn"
                onClick={() => setL1View("baseline")}
                className={cn(
                  "inline-flex items-center gap-1 h-6 rounded-sp-sm px-2.5 whitespace-nowrap shrink-0 cursor-pointer",
                  l1View === "baseline"
                    ? "bg-sp-surface font-medium text-sp-text"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                <Share2 className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.viewportBaselineChart")}</span>
              </button>
            </div>
            <button
              type="button"
              onClick={() => onOpenClassicStep("01")}
              className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text whitespace-nowrap shrink-0 cursor-pointer"
            >
              <span>{t("panels.insarWorkbench.openDetailStepBtn")}</span>
              <ArrowRight className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
            </button>
          </div>
          <div className="flex-1 min-h-0 flex flex-col overflow-hidden p-3">
            {l1View === "map" ? (
              <InsarMapPreview
                active={active && l1View === "map"}
                className="flex-1 h-full min-h-[340px]"
                scenes={scenes}
                aoiBbox={projectAoiBbox}
                referenceLat={referenceLat}
                referenceLon={referenceLon}
                testId="insar-viewport-footprint-map"
              />
            ) : pairingNetwork ? (
              <div className="flex-1 min-h-0 overflow-y-auto">
                <InsarBaselineNetworkChart network={pairingNetwork} framed={false} />
              </div>
            ) : (
              <div className="flex h-full items-center justify-center text-xs text-sp-text-muted">
                {t("panels.hyp3.stackBaselineEmptyHint")}
              </div>
            )}
          </div>
        </div>
      );
    }

    if (activeNodeId === "l2_stack_prepare" || activeNodeId === "l1_external_import") {
      const layerItems = linkedStack ? summarizeStackLayerCompleteness(linkedStack) : [];
      const stackNetwork = linkedStack ? buildBaselineNetworkFromIfgStack(linkedStack) : null;
      return (
        <div
          data-testid="insar-viewport-stack"
          className="flex-1 min-h-0 overflow-y-auto p-4 pb-6 space-y-4 bg-sp-surface"
        >
          <div className="flex items-center justify-between gap-2 border-b border-sp-divider pb-2">
            <h3 className="text-sm font-semibold text-sp-text">
              {linkedStack
                ? linkedStack.name
                : effectiveWorkspace
                  ? t("panels.insarWorkbench.linkedWorkspacePreviewTitle")
                  : t("panels.insarWorkbench.layerCompletenessLabel")}
            </h3>
            <button
              type="button"
              onClick={() => onOpenClassicStep("03")}
              className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text whitespace-nowrap shrink-0 cursor-pointer"
            >
              <span>{t("panels.insarWorkbench.openDetailStepBtn")}</span>
              <ArrowRight className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
            </button>
          </div>

          {linkedStack ? (
            <>
              <div className="flex flex-wrap items-center gap-2">
                {layerItems.map((item) => (
                  <span
                    key={item.key}
                    className={cn(
                      "inline-flex items-center gap-1.5 rounded-sp-sm px-2.5 py-1 text-xs font-medium tabular-nums",
                      item.complete
                        ? "bg-sp-success-bg text-sp-success-text"
                        : item.required
                          ? "bg-sp-danger-bg text-sp-danger-text"
                          : "bg-sp-warning-bg text-sp-warning-text",
                    )}
                  >
                    <span>{t(STACK_LAYER_LABEL_KEYS[item.key])}</span>
                    <span className="font-mono">
                      {item.present}/{item.total}
                    </span>
                  </span>
                ))}
              </div>
              {!linkedStack.has_conncomp_all && (
                <p
                  data-testid="insar-viewport-conncomp-warning"
                  className="rounded-sp-sm bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
                >
                  {t("panels.hyp3.stackConncompMissingCallout")}
                </p>
              )}
              {stackNetwork ? (
                <InsarBaselineNetworkChart network={stackNetwork} framed={false} />
              ) : (
                <p className="text-xs text-sp-text-muted">
                  {t("panels.hyp3.stackBaselineEmptyHint")}
                </p>
              )}
            </>
          ) : effectiveWorkspace ? (
            <div
              data-testid="insar-viewport-linked-workspace-summary"
              className="space-y-3 rounded-sp-sm border border-sp-line bg-sp-card p-3"
            >
              <div className="flex items-center justify-between gap-2 text-xs">
                <div className="flex items-center gap-2 min-w-0">
                  <FolderOpen className="h-4 w-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
                  <span
                    className="font-mono text-sp-text truncate"
                    title={effectiveWorkspace}
                  >
                    {formatSanitizedDirDisplay(effectiveWorkspace)}
                  </span>
                </div>
                <span
                  className={cn(
                    "rounded-sp-sm px-2 py-0.5 text-xs font-medium shrink-0",
                    hasResults
                      ? "bg-sp-success-bg text-sp-success-text"
                      : "bg-sp-surface text-sp-text-secondary border border-sp-line",
                  )}
                >
                  {hasResults
                    ? t("panels.insarPipeline.statusPass")
                    : t("panels.insarWorkbench.bindWorkspaceLabel")}
                </span>
              </div>
              {velocityPreviewSrc && (
                <div className="space-y-2">
                  <img
                    src={velocityPreviewSrc}
                    data-testid="insar-viewport-ws-preview-img"
                    alt={t("panels.hyp3.inversionResultTitle")}
                    className="w-full max-h-[300px] object-contain rounded-sp-sm border border-sp-line bg-sp-canvas"
                  />
                  <InsarVelocityColorbar
                    vabs={effectiveStats?.display_vabs_mm_yr ?? effectiveStats?.p98_abs_mm_yr}
                    colormap={velocityColormap}
                    stretchMode={
                      effectiveStats?.stretch_mode === "asymmetric"
                        ? "asymmetric"
                        : effectiveStats?.stretch_mode === "symmetric"
                          ? "symmetric"
                          : velocityStretchMode
                    }
                    vmin={effectiveStats?.display_vmin_mm_yr ?? velocityVminOverride}
                    vmax={effectiveStats?.display_vmax_mm_yr ?? velocityVmaxOverride}
                    data-testid="insar-viewport-ws-colorbar"
                  />
                </div>
              )}
              <p
                data-testid="insar-viewport-linked-ws-hint"
                className="text-xs text-sp-text-muted"
              >
                {t("panels.insarWorkbench.linkedWorkspaceRebindHint")}
              </p>
            </div>
          ) : (
            <p
              data-testid="insar-viewport-unbound-stack-hint"
              className="text-xs text-sp-text-muted"
            >
              {t("panels.insarWorkbench.unboundStackHint")}
            </p>
          )}
        </div>
      );
    }

    if (activeNodeId === "l3_dinsar_map_qc" || activeRecipeId === "sop_05_hyp3_dinsar") {
      const pairDates =
        activeDinsarPair?.reference_date && activeDinsarPair?.secondary_date
          ? `${activeDinsarPair.reference_date} → ${activeDinsarPair.secondary_date}`
          : activeDinsarPair?.pair_id ?? null;
      return (
        <div
          data-testid="insar-viewport-dinsar-map-qc"
          className="flex-1 min-h-0 overflow-y-auto px-4 pt-3 pb-6 space-y-4 bg-sp-surface"
        >
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider pb-2">
            <div className="space-y-0.5 min-w-0">
              <h3 className="text-sm font-semibold text-sp-text truncate">
                {t("panels.hyp3.dinsarSummaryCardTitle")}
              </h3>
              {pairDates && (
                <p className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
                  {pairDates}
                  {activeDinsarPair?.pass_direction ? ` · ${activeDinsarPair.pass_direction}` : ""}
                </p>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-2 shrink-0">
              {activeDinsarPair && onReopenActiveDinsarMap && (
                <button
                  type="button"
                  data-testid="insar-viewport-dinsar-open-map-btn"
                  onClick={onReopenActiveDinsarMap}
                  className="eo-settings-btn-primary h-7 px-3 text-xs whitespace-nowrap"
                >
                  <MapIcon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.dinsarReopenOnMapBtn")}</span>
                </button>
              )}
              <button
                type="button"
                data-testid="insar-viewport-dinsar-open-jobs-btn"
                onClick={() => onOpenClassicStep("02")}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
              >
                <span>{t("panels.insarWorkbench.manageJobsBtn")}</span>
                <ArrowRight className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
              </button>
            </div>
          </div>

          {activeDinsarPair ? (
            <div className="space-y-3">
              {isSafePngDataUrl(activeDinsarPair.overlay_data_url) && (
                <img
                  src={activeDinsarPair.overlay_data_url}
                  alt={pairDates ?? "HyP3 D-InSAR"}
                  data-testid="insar-viewport-dinsar-preview-img"
                  className="w-full max-h-[340px] object-contain rounded-sp-sm border border-sp-line bg-sp-canvas"
                />
              )}
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs tabular-nums">
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricRange")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {formatStatNum(activeDinsarPair.stats?.min_mm, 1)} ..{" "}
                    {formatStatNum(activeDinsarPair.stats?.max_mm, 1)}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricMedianCoh")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {formatStatNum(activeDinsarPair.stats?.median_coherence, 3)}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricBaseline")}</div>
                  <div className="font-mono font-semibold text-sp-text truncate">
                    {typeof activeDinsarPair.baseline_m === "number"
                      ? `${activeDinsarPair.baseline_m.toFixed(1)} m`
                      : "—"}
                    {activeDinsarPair.pass_direction ? ` · ${activeDinsarPair.pass_direction}` : ""}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.dinsarMetricRefPoint")}</div>
                  <div className="font-mono font-semibold text-sp-text truncate">
                    {activeDinsarPair.reference_lat != null && activeDinsarPair.reference_lon != null
                      ? `${activeDinsarPair.reference_lat.toFixed(3)}, ${activeDinsarPair.reference_lon.toFixed(3)}`
                      : "—"}
                  </div>
                </div>
              </div>
            </div>
          ) : (
            <p className="rounded-sp-sm border border-dashed border-sp-line bg-sp-card/50 px-4 py-4 text-xs text-sp-text-secondary leading-relaxed">
              {t("panels.hyp3.dinsarSummaryEmptyHint")}
            </p>
          )}

          {onOpenLocalHyp3DinsarPair && (
            <div
              data-testid="insar-viewport-dinsar-import-bar"
              className="rounded-sp-md border border-sp-line bg-sp-card p-3 space-y-2"
            >
              <div className="text-xs font-semibold text-sp-text">
                {t("panels.hyp3.openLocalHyp3PairBtn")}
              </div>
              <input
                type="text"
                data-testid="insar-viewport-dinsar-import-input"
                value={dinsarViewportPath}
                onChange={(e) => setDinsarViewportPath(e.target.value)}
                placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                className="eo-settings-input h-8 w-full px-2.5 font-mono text-xs"
              />
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    data-testid="insar-viewport-dinsar-browse-folder-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickDirectory(t("panels.hyp3.openLocalHyp3PairBtn"));
                      if (picked?.ok && picked.path) {
                        setDinsarViewportPath(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-7 px-2 text-xs"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                  </button>
                  <button
                    type="button"
                    data-testid="insar-viewport-dinsar-browse-zip-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickOpenFile(
                        t("panels.hyp3.openLocalHyp3PairBtn"),
                        ["zip"],
                      );
                      if (picked?.ok && picked.path) {
                        setDinsarViewportPath(picked.path);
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
                  data-testid="insar-viewport-dinsar-import-submit-btn"
                  disabled={openingLocalHyp3Pair || !dinsarViewportPath.trim()}
                  onClick={() => void onOpenLocalHyp3DinsarPair(dinsarViewportPath.trim())}
                  className="eo-settings-btn-primary h-7 px-3 text-xs disabled:opacity-45"
                >
                  {openingLocalHyp3Pair && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  <span>{t("panels.hyp3.openLocalHyp3PairSubmit")}</span>
                </button>
              </div>
            </div>
          )}
        </div>
      );
    }

    // L3 Inversion / post_process / default canvas
    return (
      <div
        data-testid="insar-viewport-inversion"
        className="flex-1 min-h-0 overflow-y-auto px-4 pt-3 pb-6 space-y-3 bg-sp-surface"
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider pb-2">
          <div className="space-y-0.5 min-w-0">
            <h3 className="text-sm font-semibold text-sp-text truncate">
              {t("panels.hyp3.inversionResultTitle")}
            </h3>
            {resultMeta && (
              <p className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
                {resultMeta}
              </p>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-2 shrink-0">
            {hasResults && onInterpretResults && (
              <button
                type="button"
                data-testid="insar-viewport-ai-diagnose-btn"
                onClick={() => onInterpretResults()}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
              >
                <Bot className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                <span>{t("panels.hyp3.viewportAiDiagnoseBtn")}</span>
              </button>
            )}
            {hasResults && canExportQgis && (
              <button
                type="button"
                data-testid="insar-viewport-qgis-export-btn"
                disabled={qgisPending}
                onClick={() => void handleExportQgis()}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap disabled:opacity-45"
              >
                {showQgisSpinner ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
                ) : (
                  <Download className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                )}
                <span>
                  {qgisPending
                    ? t("panels.hyp3.mapQgisExportingBtn")
                    : t("panels.hyp3.mapQgisExportBtn")}
                </span>
              </button>
            )}
            {onPushToMap && hasResults && (
              <button
                type="button"
                data-testid="insar-viewport-push-to-map-btn"
                onClick={() => onPushToMap()}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
              >
                {t("panels.hyp3.pushToMapBtn")}
              </button>
            )}
            <button
              type="button"
              data-testid="insar-viewport-open-analysis-btn"
              onClick={() => onOpenClassicStep(hasResults ? "05" : "04")}
              className={cn(
                hasResults ? "eo-settings-btn-primary" : "eo-settings-btn-secondary",
                "h-7 px-3 text-xs whitespace-nowrap",
              )}
            >
              <span>
                {hasResults
                  ? t("panels.insarWorkbench.openFullAnalysisBtn")
                  : t("panels.insarWorkbench.openDetailStepBtn")}
              </span>
              <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          </div>
        </div>

        {qgisError && (
          <div
            role="alert"
            data-testid="insar-viewport-qgis-error"
            className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
          >
            <div className="flex items-start gap-1.5 min-w-0">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
              <span className="break-words">
                {t("panels.hyp3.mapQgisExportErrorPrefix")}: {qgisError}
              </span>
            </div>
            <button
              type="button"
              data-testid="insar-viewport-qgis-retry-btn"
              onClick={() => void handleExportQgis()}
              className="shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
            >
              {t("panels.hyp3.mapActionRetryBtn")}
            </button>
          </div>
        )}

        {qgisResult && (
          <div
            data-testid="insar-viewport-qgis-export-card"
            className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-1.5 text-xs"
          >
            <div className="flex items-center gap-1.5 min-w-0">
              <CheckCircle2 className="h-3.5 w-3.5 text-sp-accent shrink-0" />
              <span className="font-medium text-sp-text shrink-0">
                {t("panels.hyp3.mapQgisExportTitle")}
              </span>
              <span
                title={qgisResult.qgz_path}
                className="font-mono text-sp-text-muted truncate"
              >
                {qgisResult.qgz_path.split(/[\\/]/).pop() || qgisResult.qgz_path}
              </span>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              <button
                type="button"
                data-testid="insar-viewport-qgis-reveal-btn"
                onClick={() => void handleRevealQgisExport(qgisResult.qgz_path)}
                className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <FolderOpen className="h-3 w-3 shrink-0" />
                <span>{t("panels.hyp3.mapQgisExportRevealBtn")}</span>
              </button>
              <button
                type="button"
                data-testid="insar-viewport-qgis-card-dismiss-btn"
                onClick={() => setQgisResult(null)}
                aria-label={t("panels.map.close")}
                className="h-6 w-6 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          </div>
        )}

        {velocityPreviewSrc && (
          <div
            data-testid="insar-viewport-velocity-preview"
            className="space-y-1.5 rounded-sp-sm border border-sp-line bg-sp-card p-2.5"
          >
            <div
              role="button"
              tabIndex={0}
              data-testid="insar-viewport-velocity-preview-trigger"
              onClick={() => onOpenClassicStep("05")}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onOpenClassicStep("05");
                }
              }}
              aria-label={t("panels.hyp3.viewportPreviewClickHint")}
              className="group relative cursor-pointer rounded-sp-sm border border-sp-divider bg-sp-canvas overflow-hidden focus:outline-none focus:ring-2 focus:ring-sp-accent/50"
            >
              <img
                src={velocityPreviewSrc}
                data-testid="insar-viewport-velocity-preview-img"
                alt={t("panels.hyp3.inversionResultTitle")}
                className={cn(
                  "w-full object-contain transition-opacity group-hover:opacity-95",
                  logDrawerExpanded ? "max-h-[195px]" : "max-h-[260px]",
                )}
              />
              <span
                data-testid="insar-viewport-preview-click-hint"
                className="pointer-events-none absolute bottom-2 right-2 inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface/90 px-2 py-0.5 text-xs font-medium text-sp-text backdrop-blur-sm shadow-xs"
              >
                <span>{t("panels.hyp3.viewportPreviewClickHint")}</span>
                <ArrowRight className="h-3 w-3 shrink-0" strokeWidth={1.75} />
              </span>
            </div>
            <InsarVelocityColorbar
              vabs={effectiveStats?.display_vabs_mm_yr ?? effectiveStats?.p98_abs_mm_yr}
              colormap={velocityColormap}
              stretchMode={
                effectiveStats?.stretch_mode === "asymmetric"
                  ? "asymmetric"
                  : effectiveStats?.stretch_mode === "symmetric"
                    ? "symmetric"
                    : velocityStretchMode
              }
              vmin={effectiveStats?.display_vmin_mm_yr ?? velocityVminOverride}
              vmax={effectiveStats?.display_vmax_mm_yr ?? velocityVmaxOverride}
              data-testid="insar-viewport-velocity-colorbar"
            />
            {onChangeVelocityDisplay && (() => {
              const effAutoVabs = effectiveStats?.display_vabs_mm_yr ?? effectiveStats?.p98_abs_mm_yr ?? null;
              const effMode: InsarStretchMode =
                velocityStretchMode === "asymmetric"
                  ? "asymmetric"
                  : velocityStretchMode === "symmetric" || velocityVabsOverride !== null
                    ? "symmetric"
                    : effectiveStats?.stretch_mode === "asymmetric"
                      ? "asymmetric"
                      : effectiveStats?.stretch_mode === "symmetric"
                        ? "symmetric"
                        : "auto";
              const polarity = getColormapPolarityInfo(velocityColormap);
              return (
                <div
                  data-testid="insar-viewport-display-controls"
                  className="space-y-1.5 pt-1 text-xs"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <ColormapPickerPopover
                      value={normalizeVelocityColormap(velocityColormap)}
                      compact={true}
                      testIdPrefix="insar-viewport-cmap"
                      onChange={(cmap) => onChangeVelocityDisplay({ colormap: cmap })}
                    />
                    <div
                      role="tablist"
                      aria-label={t("panels.insarWorkbench.denoiseFilterLabel")}
                      className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-surface p-0.5 gap-0.5"
                    >
                      {(
                        [
                          [0.4, "0.4", "panels.insarWorkbench.denoiseStandard"],
                          [0.55, "0.55", "panels.insarWorkbench.denoiseStrict"],
                          [0.0, "0", "panels.insarWorkbench.denoiseRaw"],
                        ] as const
                      ).map(([val, slug, labelKey]) => {
                        const active = Math.abs(velocityMinSpatialCoh - val) < 0.01;
                        return (
                          <button
                            key={slug}
                            type="button"
                            role="tab"
                            data-testid={`insar-viewport-filter-${slug}`}
                            aria-selected={active}
                            onClick={() => onChangeVelocityDisplay({ minSpatialCoh: val })}
                            className={cn(
                              "h-6 rounded-sp-sm px-2 cursor-pointer whitespace-nowrap transition-colors",
                              active
                                ? "bg-sp-card font-medium text-sp-text border border-sp-line"
                                : "text-sp-text-muted hover:text-sp-text",
                            )}
                          >
                            {t(labelKey)}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                  <StretchRangeControl
                    value={{
                      mode: effMode,
                      vabs: velocityVabsOverride ?? effAutoVabs,
                      vmin: velocityVminOverride ?? effectiveStats?.display_vmin_mm_yr ?? (effAutoVabs != null ? -effAutoVabs : null),
                      vmax: velocityVmaxOverride ?? effectiveStats?.display_vmax_mm_yr ?? effAutoVabs,
                    }}
                    autoVabs={effAutoVabs}
                    unit="mm/yr"
                    zeroAnchored={polarity.zeroAnchored}
                    testIdPrefix="insar-viewport-stretch"
                    onChange={(next) => {
                      if (next.mode === "auto") {
                        onChangeVelocityDisplay({
                          stretchMode: "auto",
                          vabsOverrideMmYr: null,
                          vminOverrideMmYr: null,
                          vmaxOverrideMmYr: null,
                        });
                      } else if (next.mode === "symmetric") {
                        onChangeVelocityDisplay({
                          stretchMode: "symmetric",
                          vabsOverrideMmYr: next.vabs ?? null,
                          vminOverrideMmYr: null,
                          vmaxOverrideMmYr: null,
                        });
                      } else {
                        onChangeVelocityDisplay({
                          stretchMode: "asymmetric",
                          vabsOverrideMmYr: null,
                          vminOverrideMmYr: next.vmin ?? null,
                          vmaxOverrideMmYr: next.vmax ?? null,
                        });
                      }
                    }}
                  />
                </div>
              );
            })()}
            {effectiveStats && (
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 pt-1 text-xs tabular-nums">
                <div className="rounded-sp-sm bg-sp-surface px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">Min</div>
                  <div className="font-mono font-medium text-sp-text">
                    {formatStatNum(effectiveStats.min_mm_yr)} mm/yr
                  </div>
                </div>
                <div className="rounded-sp-sm bg-sp-surface px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">Max</div>
                  <div className="font-mono font-medium text-sp-text">
                    {formatStatNum(effectiveStats.max_mm_yr)} mm/yr
                  </div>
                </div>
                <div className="rounded-sp-sm bg-sp-surface px-2.5 py-1.5 border border-sp-divider">
                  <div className="text-sp-text-muted">
                    {velocityVabsOverride !== null
                      ? t("panels.insarWorkbench.scaleRangeLabel")
                      : "P95 |v|"}
                  </div>
                  <div className="font-mono font-medium text-sp-text">
                    {velocityVabsOverride !== null
                      ? `±${formatStatNum(effectiveStats.display_vabs_mm_yr ?? effectiveStats.p98_abs_mm_yr)} mm/yr`
                      : `${formatStatNum(effectiveStats.p95_abs_mm_yr ?? effectiveStats.p98_abs_mm_yr)} mm/yr`}
                  </div>
                </div>
                <div className="rounded-sp-sm bg-sp-surface px-2.5 py-1.5 border border-sp-divider">
                  <div
                    data-testid="insar-viewport-valid-pixels-label"
                    className="text-sp-text-muted"
                  >
                    {(() => {
                      const appliedCoh =
                        typeof effectiveStats.applied_min_spatial_coh === "number" &&
                        Number.isFinite(effectiveStats.applied_min_spatial_coh)
                          ? effectiveStats.applied_min_spatial_coh
                          : velocityMinSpatialCoh;
                      return appliedCoh > 0
                        ? t("panels.insarWorkbench.displayValidPixelsFiltered", {
                            coh: appliedCoh.toFixed(2),
                          })
                        : t("panels.insarWorkbench.displayValidPixelsRaw");
                    })()}
                  </div>
                  <div className="font-mono font-medium text-sp-text">
                    {typeof (effectiveStats.full_valid_pixels ?? effectiveStats.valid_sampled_pixels) ===
                    "number"
                      ? (
                          effectiveStats.full_valid_pixels ??
                          effectiveStats.valid_sampled_pixels
                        )!.toLocaleString("en-US")
                      : "—"}
                  </div>
                </div>
              </div>
            )}
          </div>
        )}

        {modeQuality && (
          <InsarModeQualityCard
            verdict={modeQuality}
            variant="flat"
            compact={logDrawerExpanded}
            onInterpretResults={onInterpretResults}
          />
        )}

        {!hasResults && !modeQuality && !velocityPreviewSrc && (
          <div className="py-12 text-center text-xs text-sp-text-muted space-y-2">
            {effectiveWorkspace && (
              <p className="font-mono text-xs text-sp-text" title={effectiveWorkspace}>
                {formatSanitizedDirDisplay(effectiveWorkspace)}
              </p>
            )}
            <p>{t("panels.insarWorkbench.noQcMetricsYet")}</p>
            {linkedStack && (
              <p className="font-mono text-xs">
                {linkedStack.name} · {linkedStack.ready_product_count} pairs
              </p>
            )}
          </div>
        )}
      </div>
    );
  };

  return (
    <main
      data-testid="insar-synced-viewport"
      className="flex-1 min-w-0 flex flex-col overflow-hidden bg-sp-surface"
    >
      {renderMainCanvas()}
      <InsarLogDrawer
        logs={logs}
        logsByStep={logsByStep}
        emptyLabel={logEmptyLabel}
        workspaceDir={workspaceDir}
        selectedStageKey={activeNodeId ?? "workspace_prepare"}
        defaultFilterMode={
          activeRecipeId === "sop_01_local_dinsar" && isPlannedNode ? "stage" : "all"
        }
        onExpandedChange={setLogDrawerExpanded}
      />
    </main>
  );
}
