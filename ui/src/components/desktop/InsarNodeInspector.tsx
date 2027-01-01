import { useEffect, useRef, useState, type InputHTMLAttributes } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  Copy,
  FolderOpen,
  Lock,
  RotateCcw,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { isTauriDesktopHost, pickDirectory, pickOpenFile } from "@/lib/bridge";
import type { Hyp3DinsarPairResult } from "@/shell/api/insarDinsar";
import { SpSelect } from "@/components/ui/SpSelect";
import { InsarAssistantTrigger } from "./InsarAssistantTrigger";
import { InsarRemoteComputePanel } from "./InsarRemoteComputePanel";
import { NisarGslcStreamingControls } from "./NisarGslcStreamingControls";
import {
  isNisarGslcH5Path,
  NISAR_GSLC_STREAMING_DEFAULTS,
  type NisarGslcUnwrapperBackend,
} from "@/lib/nisarGslcClient";

export const NISAR_STREAMING_KEYS = [
  "streaming_mode",
  "ram_budget_mb",
  "tile_size",
  "tile_overlap",
  "unwrapper_backend",
] as const;

export function isNisarGslcInputs(opts: {
  burstInputs?: LocalBurstPairInputs | null;
  sbasInputs?: LocalSbasStackInputs | null;
  remoteBinding?: RemoteComputeProjectBinding | null;
}): boolean {
  if (opts.remoteBinding?.engine_kind === "isce3_compass_nisar") return true;
  if (
    isNisarGslcH5Path(opts.burstInputs?.master_tiff) ||
    isNisarGslcH5Path(opts.burstInputs?.secondary_tiff)
  ) {
    return true;
  }
  if (
    (opts.sbasInputs?.epochs ?? []).some((ep) => isNisarGslcH5Path(ep.tiff_path))
  ) {
    return true;
  }
  return false;
}
import type { RemotePullbackLandReceipt } from "@/shell/api/remoteCompute";
import {
  formatPipelineDuration,
  formatSanitizedDirDisplay,
} from "@/lib/insarPipelineFormatting";
import type { IfgStackSummary } from "@/shell/api/ifgManifest";
import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import {
  isBlankLocalSbasEpoch,
  isCompleteSbasEpochOrNisarH5,
  normalizeSbasInputsForBackend,
  pickLocalBurstFilePath,
  type InsarL2EngineKind,
  type InsarSopNode,
  type InsarSopRecipe,
  type LocalBurstPairInputs,
  type LocalBurstPreflightResponse,
  type LocalSbasEpochSubswath,
  type LocalSbasPreflightResponse,
  type LocalSbasStackInputs,
  type RemoteComputeProjectBinding,
  type StageQcReport,
  type StageQcStatus,
} from "@/shell/api/insarProject";

function EndVisiblePathInput({
  value,
  onChange,
  onBlur,
  onFocus,
  ...rest
}: InputHTMLAttributes<HTMLInputElement>) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const focusedRef = useRef(false);
  useEffect(() => {
    const el = inputRef.current;
    if (el && !focusedRef.current) {
      el.scrollLeft = el.scrollWidth;
    }
  }, [value]);
  return (
    <input
      {...rest}
      ref={inputRef}
      type="text"
      value={value}
      title={typeof value === "string" ? value : undefined}
      onChange={onChange}
      onFocus={(e) => {
        focusedRef.current = true;
        onFocus?.(e);
      }}
      onBlur={(e) => {
        focusedRef.current = false;
        e.currentTarget.scrollLeft = e.currentTarget.scrollWidth;
        onBlur?.(e);
      }}
    />
  );
}

type InspectorTab = "params" | "inputs" | "qc";

export interface InsarNodeInspectorProps {
  projectId?: string | null;
  recipe: InsarSopRecipe | null;
  node: InsarSopNode | null;
  activeL2Engine: InsarL2EngineKind | null;
  qcReport: StageQcReport | null;
  isStale: boolean;
  paramOverrides: Record<string, unknown>;
  effectiveParams: Record<string, unknown>;
  onUpdateParam: (key: string, value: unknown) => void;
  onResetSopDefaults: () => void;
  onSwitchToHyp3Cloud: () => void;
  onOpenClassicStep: (step: "01" | "02" | "03" | "04" | "05") => void;
  onOpenEvidenceDir?: (path: string) => void;
  onDiagnoseError?: (summary?: string | null) => void;
  onInterpretResults?: () => void;
  onLocalQcDiagnose?: () => void;
  onLocalL2Orchestrate?: () => void;
  modeQuality?: InsarModeQualityVerdict | null;
  availableStacks?: readonly IfgStackSummary[];
  linkedManifestId?: string | null;
  linkedWorkspaceDir?: string | null;
  onBindStack?: (manifestId: string | null) => void;
  onBindWorkspace?: (workspaceDir: string | null) => void;
  onImportLocalDir?: () => void;
  onVerifyBoundStack?: () => void;
  onPrepareBoundWorkspace?: () => void;
  localBurstInputs?: LocalBurstPairInputs | null;
  onUpdateLocalBurstInputs?: (inputs: LocalBurstPairInputs) => Promise<boolean | void> | void;
  onPreflightLocalBurst?: (inputs: LocalBurstPairInputs) => Promise<void> | void;
  localBurstPreflightResult?: LocalBurstPreflightResponse | null;
  localBurstPreflightError?: string | null;
  localBurstPreflightBusy?: boolean;
  onRunLocalBurst?: (inputs: LocalBurstPairInputs) => Promise<void> | void;
  localBurstRunning?: boolean;
  localSbasInputs?: LocalSbasStackInputs | null;
  onUpdateLocalSbasInputs?: (inputs: LocalSbasStackInputs) => Promise<boolean | void> | void;
  onPreflightLocalSbas?: (inputs: LocalSbasStackInputs) => Promise<void> | void;
  localSbasPreflightResult?: LocalSbasPreflightResponse | null;
  localSbasPreflightError?: string | null;
  localSbasPreflightBusy?: boolean;
  onRunLocalSbas?: (inputs: LocalSbasStackInputs) => Promise<void> | void;
  onCancelLocalSbas?: () => Promise<void> | void;
  localSbasRunning?: boolean;
  mintpyRunning?: boolean;
  projectRoot?: string | null;
  projectAoiBbox?: [number, number, number, number] | null;
  activeRecipeId?: string | null;
  remoteComputeBinding?: RemoteComputeProjectBinding | null;
  onRemotePullbackComplete?: (receipt: RemotePullbackLandReceipt) => void;
  onOpenLocalHyp3DinsarPair?: (inputPath: string) => void | Promise<void>;
  openingLocalHyp3Pair?: boolean;
  activeDinsarPair?: Hyp3DinsarPairResult | null;
  onReopenActiveDinsarMap?: () => void;
}

function qcToneClass(status: StageQcStatus, isStale: boolean): string {
  if (isStale) return "bg-sp-warning-bg text-sp-warning-text";
  switch (status) {
    case "pass":
    case "cached":
      return "bg-sp-success-bg text-sp-success-text";
    case "warn":
      return "bg-sp-warning-bg text-sp-warning-text";
    case "block":
      return "bg-sp-danger-bg text-sp-danger-text";
    default:
      return "bg-sp-card text-sp-text-muted";
  }
}

function statusLabelKey(
  status: StageQcStatus,
  isStale: boolean,
  isExternalLinked = false,
): MessageKey {
  if (isStale) return "panels.insarWorkbench.staleBadge";
  if (isExternalLinked && (status === "cached" || status === "pass")) {
    return "panels.insarPipeline.statusExternalCompleted";
  }
  switch (status) {
    case "pass":
      return "panels.insarPipeline.statusPass";
    case "warn":
      return "panels.insarPipeline.statusWarn";
    case "block":
      return "panels.insarPipeline.statusBlock";
    case "cached":
      return "panels.insarPipeline.statusCached";
    case "skipped":
      return "panels.insarPipeline.statusSkipped";
    case "running":
      return "panels.insarPipeline.statusRunning";
    case "planned":
      return "panels.insarPipeline.statusPlanned";
    default:
      return "panels.insarPipeline.statusPending";
  }
}

const QC_METRIC_LABEL_KEYS: Record<string, MessageKey> = {
  verdict_id: "panels.insarWorkbench.qcMetricVerdictId",
  mode_quality_status: "panels.insarWorkbench.qcMetricQualityStatus",
  base_mode: "panels.insarWorkbench.qcMetricBaseMode",
  corrected_mode: "panels.insarWorkbench.qcMetricCorrectedMode",
  stable_rms_no_median_mm: "panels.insarWorkbench.qcMetricStableRmsNo",
  stable_rms_corrected_median_mm: "panels.insarWorkbench.qcMetricStableRmsCorrected",
  dem_corr_no: "panels.insarWorkbench.qcMetricDemCorrNo",
  dem_corr_corrected: "panels.insarWorkbench.qcMetricDemCorrCorrected",
  valid_retention_ratio: "panels.insarWorkbench.qcMetricValidRetention",
  pair_count: "panels.insarWorkbench.qcMetricPairCount",
  completed_pairs: "panels.insarWorkbench.qcMetricCompletedPairs",
  resumed_pairs: "panels.insarWorkbench.qcMetricResumedPairs",
  epoch_count: "panels.insarWorkbench.qcMetricEpochCount",
  min_mm_yr: "panels.insarWorkbench.qcMetricMinMmYr",
  max_mm_yr: "panels.insarWorkbench.qcMetricMaxMmYr",
  mean_mm_yr: "panels.insarWorkbench.qcMetricMeanMmYr",
  p98_abs_mm_yr: "panels.insarWorkbench.qcMetricP98AbsMmYr",
  valid_sampled_pixels: "panels.insarWorkbench.qcMetricValidPixels",
  duration_ms_total: "panels.insarWorkbench.qcMetricDurationTotal",
  mean_coherence: "panels.insarWorkbench.qcMetricMeanCoherence",
  median_coherence: "panels.insarWorkbench.qcMetricMedianCoherence",
  p90_coherence: "panels.insarWorkbench.qcMetricP90Coherence",
  valid_pixel_ratio: "panels.insarWorkbench.qcMetricValidPixelRatio",
  perp_baseline_m: "panels.insarWorkbench.qcMetricPerpBaseline",
  parallel_baseline_m: "panels.insarWorkbench.qcMetricParallelBaseline",
  temporal_baseline_days: "panels.insarWorkbench.qcMetricTemporalBaseline",
  dem_source: "panels.insarWorkbench.qcMetricDemSource",
  dem_coverage_ratio: "panels.insarWorkbench.qcMetricDemCoverageRatio",
  coreg_lut_max_residual_px: "panels.insarWorkbench.qcMetricCoregLutMaxResidual",
  mean_range_offset_px: "panels.insarWorkbench.qcMetricMeanRangeOffset",
  mean_azimuth_offset_px: "panels.insarWorkbench.qcMetricMeanAzimuthOffset",
  multilook: "panels.insarWorkbench.qcMetricMultilook",
  output_shape: "panels.insarWorkbench.qcMetricOutputShape",
  radar_wavelength_m: "panels.insarWorkbench.qcMetricRadarWavelength",
  unwrapped_valid_ratio: "panels.insarWorkbench.qcMetricUnwrappedValidRatio",
  unwrap_method: "panels.insarWorkbench.qcMetricUnwrapMethod",
  residue_count: "panels.insarWorkbench.qcMetricResidueCount",
  residue_density: "panels.insarWorkbench.qcMetricResidueDensity",
  connected_components: "panels.insarWorkbench.qcMetricConnectedComponents",
  main_component_ratio: "panels.insarWorkbench.qcMetricMainComponentRatio",
  re_wrapped_rmse_rad: "panels.insarWorkbench.qcMetricReWrappedRmse",
  reference_pixel: "panels.insarWorkbench.qcMetricReferencePixel",
  reference_latlon: "panels.insarWorkbench.qcMetricReferenceLatLon",
  los_min_mm: "panels.insarWorkbench.qcMetricLosMinMm",
  los_max_mm: "panels.insarWorkbench.qcMetricLosMaxMm",
  los_mean_mm: "panels.insarWorkbench.qcMetricLosMeanMm",
  los_p98_abs_mm: "panels.insarWorkbench.qcMetricLosP98AbsMm",
  geocode_crs_epsg: "panels.insarWorkbench.qcMetricGeocodeCrsEpsg",
  geocode_shape: "panels.insarWorkbench.qcMetricGeocodeShape",
  geocode_resolution_deg: "panels.insarWorkbench.qcMetricGeocodeResDeg",
  geocoded_wgs84_bbox: "panels.insarWorkbench.qcMetricGeocodedBbox",
  geocode_valid_pixel_ratio: "panels.insarWorkbench.qcMetricGeocodeValidRatio",
  dem_fallback_ratio: "panels.insarWorkbench.qcMetricDemFallbackRatio",
  subswath_merge_qc: "panels.insarWorkbench.qcMetricSubswathMerge",
  burst_count: "panels.insarWorkbench.qcMetricBurstCount",
  esd_applied: "panels.insarWorkbench.qcMetricEsdApplied",
  esd_azimuth_offset_px: "panels.insarWorkbench.qcMetricEsdAzimuthOffset",
  esd_coherence: "panels.insarWorkbench.qcMetricEsdCoherence",
  esd_overlap_pixels: "panels.insarWorkbench.qcMetricEsdOverlapPixels",
  max_seam_residual_rad: "panels.insarWorkbench.qcMetricMaxSeamResidual",
  low_overlap_warning_pairs: "panels.insarWorkbench.qcMetricLowOverlapWarningPairs",
  max_post_merge_rewrap_rmse_rad: "panels.insarWorkbench.qcMetricMaxPostMergeRmse",
};

function middleTruncateId(raw: string, head = 6, tail = 6): string {
  if (raw.length <= head + tail + 3) return raw;
  return `${raw.slice(0, head)}…${raw.slice(-tail)}`;
}

const QC_METRIC_PHYSICAL_ORDER: readonly string[] = [
  // 1. Coherence
  "mean_coherence",
  "median_coherence",
  "p90_coherence",
  "valid_pixel_ratio",
  // 2. Coregistration
  "coreg_lut_max_residual_px",
  "mean_azimuth_offset_px",
  "mean_range_offset_px",
  // 3. Baseline & Radar
  "perp_baseline_m",
  "parallel_baseline_m",
  "temporal_baseline_days",
  "radar_wavelength_m",
  // 4. Geometry & DEM
  "multilook",
  "output_shape",
  "dem_source",
  "dem_coverage_ratio",
  // 5. Unwrapping & LOS displacement
  "unwrap_method",
  "unwrapped_valid_ratio",
  "residue_count",
  "residue_density",
  "connected_components",
  "main_component_ratio",
  "re_wrapped_rmse_rad",
  "reference_pixel",
  "reference_latlon",
  "los_min_mm",
  "los_max_mm",
  "los_mean_mm",
  "los_p98_abs_mm",
  // 6. Geocoding
  "geocode_crs_epsg",
  "geocode_shape",
  "geocode_resolution_deg",
  "geocoded_wgs84_bbox",
  "geocode_valid_pixel_ratio",
  "dem_fallback_ratio",
  // 7. Multi-burst stitching & ESD
  "burst_count",
  "esd_applied",
  "esd_azimuth_offset_px",
  "esd_coherence",
  "esd_overlap_pixels",
  // 8. Multi-subswath SBAS stack seam QC
  "completed_pairs",
  "resumed_pairs",
  "max_seam_residual_rad",
  "low_overlap_warning_pairs",
  "max_post_merge_rewrap_rmse_rad",
];

function getMetricOrderIndex(key: string): number {
  const idx = QC_METRIC_PHYSICAL_ORDER.indexOf(key);
  return idx === -1 ? QC_METRIC_PHYSICAL_ORDER.length : idx;
}

function formatQcWarningPill(
  warning: string,
  demCoverageRatio: unknown,
  t: ReturnType<typeof useI18n>["t"],
): string {
  const localizeCode = (code: string): string => {
    if (code === "NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED") {
      return t("panels.insarWorkbench.burstWarningNoDemPill");
    }
    if (code === "PARTIAL_DEM_COVERAGE") {
      if (typeof demCoverageRatio === "number" && Number.isFinite(demCoverageRatio)) {
        const pct = demCoverageRatio <= 1 ? demCoverageRatio * 100 : demCoverageRatio;
        return t("panels.insarWorkbench.burstWarningPartialDemPill", {
          pct: `${pct.toFixed(1)}%`,
        });
      }
      return t("panels.insarWorkbench.burstWarningPartialDemPillShort");
    }
    if (code === "MCF_FALLBACK_TO_QGFF") {
      return t("panels.insarWorkbench.burstWarningMcfFallbackPill");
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
    if (code === "SBAS_NETWORK_DISCONNECTED") {
      return t("panels.insarWorkbench.sbasWarningNetworkDisconnected");
    }
    if (code === "Post-processing QC verdict is stale due to upstream parameter override") {
      return t("panels.insarWorkbench.qcWarnPostProcessStale");
    }
    if (
      code ===
      "Stage cache invalidated by current recipe parameter overrides or changed inputs"
    ) {
      return t("panels.insarWorkbench.qcWarnStageCacheInvalidated");
    }
    if (code === "Stack requires spatial clip/align before inversion") {
      return t("panels.insarWorkbench.qcWarnClipAlignRequired");
    }
    if (code === "One or more pairs lack conncomp layers; keep unwrap_error_method=no") {
      return t("panels.insarWorkbench.qcWarnConncompMissing");
    }
    return code;
  };
  const pairMatch = /^(\d{8})_(\d{8}):\s*(.+)$/.exec(warning.trim());
  if (pairMatch) {
    return `${pairMatch[1]}→${pairMatch[2]}: ${localizeCode(pairMatch[3].trim())}`;
  }
  const genericPrefix = /^([A-Za-z0-9._-]+):\s*([A-Z][A-Z0-9_]+)$/.exec(warning.trim());
  if (genericPrefix) {
    return `${genericPrefix[1]}: ${localizeCode(genericPrefix[2])}`;
  }
  return localizeCode(warning);
}

function formatQcMetricValue(
  key: string,
  value: unknown,
  t: ReturnType<typeof useI18n>["t"],
): string {
  if (value === null || value === undefined) return "—";
  if (
    (key === "valid_retention_ratio" ||
      key === "valid_pixel_ratio" ||
      key === "dem_coverage_ratio" ||
      key === "unwrapped_valid_ratio" ||
      key === "main_component_ratio" ||
      key === "geocode_valid_pixel_ratio" ||
      key === "dem_fallback_ratio") &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    const pct = value <= 1 ? value * 100 : value;
    return `${pct.toFixed(1)}%`;
  }
  if (
    (key === "los_min_mm" ||
      key === "los_max_mm" ||
      key === "los_mean_mm" ||
      key === "los_p98_abs_mm") &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return `${value.toLocaleString("en-US", {
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    })} mm`;
  }
  if (key === "unwrap_method" && typeof value === "string") {
    if (value === "mcf") return t("panels.insarWorkbench.burstUnwrapMethodMcf");
    if (value === "quality_guided") return t("panels.insarWorkbench.burstUnwrapMethodQgff");
    return value;
  }
  if (
    (key === "max_seam_residual_rad" || key === "max_post_merge_rewrap_rmse_rad") &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return `${value.toFixed(3)} rad`;
  }
  if (key === "low_overlap_warning_pairs" && typeof value === "number" && Number.isFinite(value)) {
    return value.toLocaleString("en-US");
  }
  if (key === "re_wrapped_rmse_rad" && typeof value === "number" && Number.isFinite(value)) {
    return `${value === 0 ? "0.0" : value.toExponential(1)} rad`;
  }
  if (key === "esd_applied" && typeof value === "boolean") {
    return value
      ? t("panels.insarWorkbench.qcEsdAppliedYes")
      : t("panels.insarWorkbench.qcEsdAppliedNo");
  }
  if (key === "esd_azimuth_offset_px" && typeof value === "number" && Number.isFinite(value)) {
    return `${value.toFixed(5)} px`;
  }
  if (key === "esd_coherence" && typeof value === "number" && Number.isFinite(value)) {
    return value.toFixed(3);
  }
  if (
    key === "subswath_merge_qc" &&
    value &&
    typeof value === "object" &&
    "subswaths" in value &&
    Array.isArray((value as { subswaths?: unknown[] }).subswaths)
  ) {
    const mqc = value as {
      anchor_subswath?: string;
      subswaths?: string[];
      seams?: Array<{ target_subswath?: string; post_align_residual_rad?: number }>;
    };
    const swList = (mqc.subswaths ?? []).join("+");
    const maxRes = (mqc.seams ?? []).reduce(
      (acc, s) => Math.max(acc, Math.abs(s.post_align_residual_rad ?? 0)),
      0,
    );
    return t("panels.insarWorkbench.qcMetricSubswathMergeValue", {
      subswaths: swList,
      anchor: mqc.anchor_subswath ?? "IW2",
      res: `${maxRes.toFixed(3)} rad`,
    });
  }
  if (
    (key === "burst_count" || key === "esd_overlap_pixels") &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return value.toLocaleString();
  }
  if (key === "residue_density" && typeof value === "number" && Number.isFinite(value)) {
    return `${(value * 100).toFixed(2)}%`;
  }
  if (key === "geocode_resolution_deg" && typeof value === "number" && Number.isFinite(value)) {
    return `${value.toFixed(6)}°`;
  }
  if (
    key === "geocode_shape" &&
    Array.isArray(value) &&
    value.length === 2 &&
    typeof value[0] === "number" &&
    typeof value[1] === "number"
  ) {
    return `${value[0].toLocaleString("en-US")} × ${value[1].toLocaleString("en-US")}`;
  }
  if (
    key === "reference_pixel" &&
    Array.isArray(value) &&
    value.length === 2 &&
    typeof value[0] === "number" &&
    typeof value[1] === "number"
  ) {
    return `[${value[0]}, ${value[1]}]`;
  }
  if (
    key === "reference_latlon" &&
    Array.isArray(value) &&
    value.length === 2 &&
    typeof value[0] === "number" &&
    typeof value[1] === "number"
  ) {
    return `${value[0].toFixed(4)}°, ${value[1].toFixed(4)}°`;
  }
  if (
    key === "geocoded_wgs84_bbox" &&
    Array.isArray(value) &&
    value.length === 4 &&
    value.every((n) => typeof n === "number" && Number.isFinite(n))
  ) {
    return `${value[0].toFixed(3)}, ${value[1].toFixed(3)} → ${value[2].toFixed(3)}, ${value[3].toFixed(3)}`;
  }
  if (
    (key === "perp_baseline_m" || key === "parallel_baseline_m") &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return `${value.toFixed(1)} m`;
  }
  if (
    key === "temporal_baseline_days" &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return `${value.toFixed(1)} d`;
  }
  if (key === "dem_source" && typeof value === "string") {
    if (value === "external_geotiff") {
      return t("panels.insarWorkbench.burstDemSourceExternal");
    }
    if (value === "xml_geogrid_fallback") {
      return t("panels.insarWorkbench.burstDemSourceXmlFallback");
    }
    return value;
  }
  if (
    key === "coreg_lut_max_residual_px" &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    if (value !== 0 && Math.abs(value) < 1e-3) {
      return `${value.toExponential(1)} px`;
    }
    return `${value.toFixed(3)} px`;
  }
  if (
    (key === "mean_range_offset_px" || key === "mean_azimuth_offset_px") &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return `${value.toFixed(3)} px`;
  }
  if (
    key === "multilook" &&
    Array.isArray(value) &&
    value.length === 2 &&
    typeof value[0] === "number" &&
    typeof value[1] === "number"
  ) {
    return t("panels.insarWorkbench.burstMultilookFormat", {
      rg: String(value[0]),
      az: String(value[1]),
    });
  }
  if (
    key === "output_shape" &&
    Array.isArray(value) &&
    value.length === 2 &&
    typeof value[0] === "number" &&
    typeof value[1] === "number" &&
    Number.isFinite(value[0]) &&
    Number.isFinite(value[1])
  ) {
    return `${value[0].toLocaleString("en-US")} × ${value[1].toLocaleString("en-US")}`;
  }
  if (
    key === "radar_wavelength_m" &&
    typeof value === "number" &&
    Number.isFinite(value)
  ) {
    return `${(value * 100).toFixed(2)} cm`;
  }
  if (key === "valid_sampled_pixels" && typeof value === "number" && Number.isFinite(value)) {
    return value.toLocaleString("en-US");
  }
  if (key === "duration_ms_total" && typeof value === "number" && Number.isFinite(value)) {
    return formatPipelineDuration(value);
  }
  if (key === "verdict_id") {
    return middleTruncateId(String(value));
  }
  if (key === "geocode_crs_epsg" && typeof value === "number" && Number.isFinite(value)) {
    return String(Math.trunc(value));
  }
  if (typeof value === "number") {
    return Number.isInteger(value) ? value.toLocaleString("en-US") : value.toFixed(3);
  }
  return String(value);
}

/**
 * Single-focus 3-tab inspector pane (Params | Inputs & Cache | QC Gate).
 * Renders ONLY the selected node's parameters with honest lock/default/modified
 * indicators and zero nested card wrappers.
 */
export function InsarNodeInspector({
  projectId = null,
  recipe,
  node,
  activeL2Engine,
  qcReport,
  isStale,
  paramOverrides,
  effectiveParams,
  onUpdateParam,
  onResetSopDefaults,
  onSwitchToHyp3Cloud: _onSwitchToHyp3Cloud,
  onOpenClassicStep,
  onOpenEvidenceDir,
  onDiagnoseError: _onDiagnoseError,
  onInterpretResults: _onInterpretResults,
  onLocalQcDiagnose,
  onLocalL2Orchestrate,
  modeQuality = null,
  availableStacks = [],
  linkedManifestId = null,
  linkedWorkspaceDir = null,
  onBindStack,
  onBindWorkspace,
  onImportLocalDir,
  onVerifyBoundStack,
  onPrepareBoundWorkspace,
  localBurstInputs = null,
  onUpdateLocalBurstInputs,
  onPreflightLocalBurst,
  localBurstPreflightResult = null,
  localBurstPreflightError = null,
  localBurstPreflightBusy = false,
  onRunLocalBurst,
  localBurstRunning = false,
  localSbasInputs = null,
  onUpdateLocalSbasInputs,
  onPreflightLocalSbas,
  localSbasPreflightResult = null,
  localSbasPreflightError = null,
  localSbasPreflightBusy = false,
  onRunLocalSbas,
  onCancelLocalSbas,
  localSbasRunning = false,
  mintpyRunning = false,
  projectRoot = null,
  projectAoiBbox = null,
  activeRecipeId = null,
  remoteComputeBinding = null,
  onRemotePullbackComplete,
  onOpenLocalHyp3DinsarPair,
  openingLocalHyp3Pair = false,
  activeDinsarPair = null,
  onReopenActiveDinsarMap,
}: InsarNodeInspectorProps) {
  const { t } = useI18n();
  const [activeTab, setActiveTab] = useState<InspectorTab>("params");
  const [dinsarInspectorPath, setDinsarInspectorPath] = useState("");
  const [workspaceDraft, setWorkspaceDraft] = useState<string>(linkedWorkspaceDir ?? "");
  const [copiedVerdictId, setCopiedVerdictId] = useState(false);
  const [burstDraft, setBurstDraft] = useState<LocalBurstPairInputs>(localBurstInputs ?? {});
  const burstDraftRef = useRef<LocalBurstPairInputs>(localBurstInputs ?? {});
  const burstDraftRevRef = useRef<number>(0);
  const burstDraftDirtyRef = useRef<boolean>(false);
  const prevBurstProjectIdRef = useRef<string | null | undefined>(projectId);
  const mountedRef = useRef<boolean>(true);
  const activeProjectIdRef = useRef<string | null | undefined>(projectId);
  const browseGenRef = useRef<number>(0);
  const [sbasDraft, setSbasDraft] = useState<LocalSbasStackInputs>(
    localSbasInputs ?? { epochs: [], dem_path: null },
  );
  const sbasDraftRef = useRef<LocalSbasStackInputs>(
    localSbasInputs ?? { epochs: [], dem_path: null },
  );
  const sbasDraftRevRef = useRef<number>(0);
  const sbasDraftDirtyRef = useRef<boolean>(false);
  const sbasBrowseGenRef = useRef<number>(0);
  const prevSbasProjectIdRef = useRef<string | null | undefined>(projectId);
  const [expandedSbasEpochSubswaths, setExpandedSbasEpochSubswaths] = useState<
    Record<number, boolean>
  >({});

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      browseGenRef.current += 1;
      sbasBrowseGenRef.current += 1;
    };
  }, []);

  useEffect(() => {
    activeProjectIdRef.current = projectId;
  }, [projectId]);

  useEffect(() => {
    setWorkspaceDraft(linkedWorkspaceDir ?? "");
  }, [linkedWorkspaceDir]);

  useEffect(() => {
    if (prevBurstProjectIdRef.current !== projectId) {
      prevBurstProjectIdRef.current = projectId;
      activeProjectIdRef.current = projectId;
      browseGenRef.current += 1;
      burstDraftRevRef.current += 1;
      burstDraftDirtyRef.current = false;
      const incoming = localBurstInputs ?? {};
      burstDraftRef.current = incoming;
      setBurstDraft(incoming);
      return;
    }
    if (burstDraftDirtyRef.current) {
      return;
    }
    const incoming = localBurstInputs ?? {};
    burstDraftRef.current = incoming;
    setBurstDraft(incoming);
  }, [projectId, localBurstInputs]);

  useEffect(() => {
    const incoming = localSbasInputs ?? { epochs: [], dem_path: null };
    if (prevSbasProjectIdRef.current !== projectId) {
      prevSbasProjectIdRef.current = projectId;
      sbasBrowseGenRef.current += 1;
      sbasDraftRevRef.current += 1;
      sbasDraftDirtyRef.current = false;
      sbasDraftRef.current = incoming;
      setSbasDraft(incoming);
      setExpandedSbasEpochSubswaths({});
      return;
    }
    if (sbasDraftDirtyRef.current) {
      return;
    }
    const hasIncompleteLocal = sbasDraftRef.current.epochs.some(
      (ep) => !isCompleteSbasEpochOrNisarH5(ep) && !isBlankLocalSbasEpoch(ep),
    );
    if (hasIncompleteLocal) {
      return;
    }
    sbasBrowseGenRef.current += 1;
    sbasDraftRevRef.current += 1;
    sbasDraftRef.current = incoming;
    setSbasDraft(incoming);
  }, [projectId, localSbasInputs]);

  type BurstStringPathKey =
    | "master_tiff"
    | "master_xml"
    | "secondary_tiff"
    | "secondary_xml"
    | "dem_path"
    | "master_eof"
    | "secondary_eof";

  const updateBurstDraft = (
    nextOrUpdater:
      | LocalBurstPairInputs
      | ((prev: LocalBurstPairInputs) => LocalBurstPairInputs),
    options?: { structural?: boolean },
  ) => {
    const prev = burstDraftRef.current;
    const next = typeof nextOrUpdater === "function" ? nextOrUpdater(prev) : nextOrUpdater;
    if (options?.structural) {
      browseGenRef.current += 1;
    }
    burstDraftRevRef.current += 1;
    burstDraftDirtyRef.current = true;
    burstDraftRef.current = next;
    setBurstDraft(next);
  };

  const setBurstField = (key: BurstStringPathKey, value: string) => {
    updateBurstDraft((prev) => ({ ...prev, [key]: value.trim() ? value : null }));
  };

  const hasInvalidSubswathGroups = (draft: LocalBurstPairInputs): boolean => {
    const groups = draft.subswath_groups ?? [];
    if (groups.length === 1) return true;
    return groups.some(
      (g) =>
        g.pairs.length === 0 ||
        g.pairs.some(
          (p) =>
            !p.master_tiff.trim() ||
            !p.master_xml.trim() ||
            !p.secondary_tiff.trim() ||
            !p.secondary_xml.trim(),
        ),
    );
  };

  const persistBurstInputs = async (next: LocalBurstPairInputs): Promise<void> => {
    if (!onUpdateLocalBurstInputs) return;
    if (hasInvalidSubswathGroups(next)) {
      burstDraftDirtyRef.current = true;
      return;
    }
    const callProjectId = activeProjectIdRef.current;
    const savedRev = burstDraftRevRef.current;
    try {
      const ok = await onUpdateLocalBurstInputs(next);
      if (mountedRef.current && activeProjectIdRef.current === callProjectId) {
        if (ok === false) {
          burstDraftDirtyRef.current = true;
        } else if (burstDraftRevRef.current === savedRev) {
          burstDraftDirtyRef.current = false;
        }
      }
    } catch {
      if (mountedRef.current && activeProjectIdRef.current === callProjectId) {
        burstDraftDirtyRef.current = true;
      }
    }
  };

  const browseBurstFile = async (key: BurstStringPathKey, extensions: string[]) => {
    if (!isTauriDesktopHost()) return;
    const startProjectId = activeProjectIdRef.current;
    const startGen = ++browseGenRef.current;
    const picked = await pickLocalBurstFilePath(extensions);
    if (
      !picked ||
      !mountedRef.current ||
      activeProjectIdRef.current !== startProjectId ||
      browseGenRef.current !== startGen
    ) {
      return;
    }
    const nextDraft: LocalBurstPairInputs = { ...burstDraftRef.current, [key]: picked };
    updateBurstDraft(nextDraft);
    if (!hasInvalidSubswathGroups(nextDraft)) {
      await persistBurstInputs(nextDraft);
    }
  };

  const browseSubswathBurstFile = async (
    subswath: string,
    pairIdx: number,
    fieldKey: "master_tiff" | "master_xml" | "secondary_tiff" | "secondary_xml",
    extensions: string[],
  ) => {
    if (!isTauriDesktopHost()) return;
    const startProjectId = activeProjectIdRef.current;
    const startGen = ++browseGenRef.current;
    const picked = await pickLocalBurstFilePath(extensions);
    if (
      !picked ||
      !mountedRef.current ||
      activeProjectIdRef.current !== startProjectId ||
      browseGenRef.current !== startGen
    ) {
      return;
    }
    updateBurstDraft((prev) => {
      const groups = prev.subswath_groups ?? [];
      const idx = groups.findIndex((g) => g.subswath === subswath);
      if (idx < 0 || pairIdx < 0 || pairIdx >= groups[idx].pairs.length) {
        return prev;
      }
      const nextGroups = groups.slice();
      const targetGrp = nextGroups[idx];
      const nextPairs = targetGrp.pairs.slice();
      nextPairs[pairIdx] = { ...nextPairs[pairIdx], [fieldKey]: picked };
      nextGroups[idx] = { ...targetGrp, pairs: nextPairs };
      return { ...prev, subswath_groups: nextGroups };
    });
  };

  const detectPrimarySubswath = (): "IW1" | "IW2" | "IW3" | null => {
    const probe = `${burstDraft.master_xml ?? ""} ${burstDraft.master_tiff ?? ""}`;
    const m = /(?:^|[^a-z0-9])(iw[123])(?:[^a-z0-9]|$)/i.exec(probe);
    return m ? (m[1].toUpperCase() as "IW1" | "IW2" | "IW3") : null;
  };

  const handleCopyVerdictId = (rawId: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(rawId).catch(() => undefined);
    }
    setCopiedVerdictId(true);
    window.setTimeout(() => setCopiedVerdictId(false), 1600);
  };

  if (!recipe || !node) {
    return (
      <aside
        data-testid="insar-node-inspector"
        className="w-full min-[1080px]:w-[356px] shrink-0 h-full border-r border-sp-line bg-sp-surface p-6 flex items-center justify-center text-xs text-sp-text-muted text-center"
      >
        {t("panels.insarWorkbench.selectNodePrompt")}
      </aside>
    );
  }

  const isSop01 = recipe.recipe_id === "sop_01_local_dinsar";
  const isSop02 = recipe.recipe_id === "sop_02_local_sbas";
  const selectedEngineOption = recipe.allowed_l2_engines.find(
    (o) => o.engine === (activeL2Engine ?? recipe.default_l2_engine),
  );
  const isPlannedRecipe =
    selectedEngineOption?.support_state === "planned_l2" ||
    recipe.engine_support_state === "planned_l2" ||
    (activeL2Engine === "rust_local" && !isSop01 && !isSop02);
  const status: StageQcStatus = qcReport?.status ?? (isPlannedRecipe ? "planned" : "pending");
  const isPlanned =
    isPlannedRecipe ||
    status === "planned" ||
    node.default_params.engine_support_state === "planned_l2";

  const isParamModified = (key: string): boolean =>
    Object.prototype.hasOwnProperty.call(paramOverrides, key);
  const isParamLocked = (key: string): boolean => node.locked_params.includes(key);

  const showNisarStreamingControls = isNisarGslcInputs({
    burstInputs: burstDraft,
    sbasInputs: sbasDraft,
    remoteBinding: remoteComputeBinding,
  });

  // [P1 #2] Attribute overrides strictly to THIS node's editable parameters.
  const nodeEditableKeys = new Set(
    (node.affected_param_keys.length > 0
      ? node.affected_param_keys
      : Object.keys(node.default_params)
    ).filter((k) => !isParamLocked(k)),
  );
  if (
    showNisarStreamingControls &&
    (node.node_id === "l2_local_coreg_ifg" || node.node_id === "l2_local_ifg_stack")
  ) {
    for (const k of NISAR_STREAMING_KEYS) {
      if (!isParamLocked(k)) {
        nodeEditableKeys.add(k);
      }
    }
  }
  const nodeOverridesCount = Object.keys(paramOverrides).filter((k) =>
    nodeEditableKeys.has(k),
  ).length;

  const paramBadge = (key: string) => {
    if (isParamLocked(key)) {
      return (
        <span
          title={t("panels.insarSop.lockedParamTooltip")}
          className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-1.5 py-0.5 text-xs text-sp-text-muted shrink-0"
        >
          <Lock className="h-3 w-3" strokeWidth={1.75} />
          {t("panels.insarWorkbench.lockedBadge")}
        </span>
      );
    }
    if (isParamModified(key)) {
      return (
        <span
          data-testid={`insar-param-modified-${key}`}
          className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-warning-bg px-1.5 py-0.5 text-xs font-medium text-sp-warning-text shrink-0"
        >
          <span className="h-1.5 w-1.5 rounded-full bg-sp-warning-text" aria-hidden="true" />
          {t("panels.insarWorkbench.modifiedBadge")}
        </span>
      );
    }
    return (
      <span className="inline-flex items-center rounded-sp-sm bg-sp-card px-1.5 py-0.5 text-xs text-sp-text-muted shrink-0">
        {t("panels.insarWorkbench.defaultBadge")}
      </span>
    );
  };

  const renderParamControl = (key: string) => {
    const locked = isParamLocked(key);
    const val = effectiveParams[key] ?? node.default_params[key];
    const controlId = `insar-param-${key}`;

    if (key === "network_coherence_based" || key === "network_keep_min_span_tree") {
      const checked = Boolean(val);
      return (
        <div key={key} className="space-y-1 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={controlId} className="flex items-center gap-2 text-xs text-sp-text cursor-pointer min-w-0">
              <input
                id={controlId}
                type="checkbox"
                data-testid={controlId}
                disabled={locked || isPlanned}
                checked={checked}
                onChange={(e) => onUpdateParam(key, e.target.checked)}
                className="h-3.5 w-3.5 accent-[var(--sp-accent-fill)]"
              />
              <span className="truncate">
                {key === "network_coherence_based"
                  ? t("panels.insarWorkbench.networkCoherenceBasedLabel")
                  : t("panels.insarWorkbench.networkKeepMstLabel")}
              </span>
            </label>
            {paramBadge(key)}
          </div>
        </div>
      );
    }

    if (key === "network_min_coherence") {
      const numVal = typeof val === "number" ? val : 0.45;
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={controlId} className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.coherenceThresholdLabel")}
            </label>
            {paramBadge(key)}
          </div>
          <input
            id={controlId}
            type="number"
            data-testid={controlId}
            min={0}
            max={1}
            step={0.05}
            disabled={locked || isPlanned}
            value={numVal}
            onChange={(e) => {
              const parsed = Number.parseFloat(e.target.value);
              if (Number.isFinite(parsed)) {
                onUpdateParam(key, Math.min(1, Math.max(0, parsed)));
              }
            }}
            className="eo-settings-input h-8 w-full font-mono text-xs tabular-nums [appearance:textfield] [&::-webkit-outer-spin-button]:appearance-none [&::-webkit-inner-spin-button]:appearance-none"
          />
        </div>
      );
    }

    if (key === "reference_lalo") {
      const strVal = typeof val === "string" ? val : "";
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={controlId} className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.referenceLaloLabel")}
            </label>
            {paramBadge(key)}
          </div>
          <input
            id={controlId}
            type="text"
            data-testid={controlId}
            disabled={locked || isPlanned}
            value={strVal}
            placeholder="auto"
            onChange={(e) => onUpdateParam(key, e.target.value)}
            className="eo-settings-input h-8 w-full font-mono text-xs tabular-nums"
          />
        </div>
      );
    }

    if (key === "unwrap_error_method") {
      const rawVal = typeof val === "string" ? val : "no";
      const strVal =
        rawVal.toLowerCase().replace(/-/g, "_") === "bridging_phase_closure"
          ? "bridging+phase_closure"
          : rawVal;
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.unwrapMethodLabel")}
            </span>
            {paramBadge(key)}
          </div>
          <SpSelect
            data-testid={controlId}
            value={strVal}
            disabled={locked || isPlanned}
            options={[
              { value: "no", label: t("panels.hyp3.inversionUnwrapNo") },
              { value: "bridging", label: t("panels.hyp3.inversionUnwrapBridging") },
              { value: "phase_closure", label: t("panels.hyp3.inversionUnwrapPhaseClosure") },
              {
                value: "bridging+phase_closure",
                label: t("panels.hyp3.inversionUnwrapBridgingPhaseClosure"),
              },
            ]}
            onChange={(v) => onUpdateParam(key, v)}
          />
        </div>
      );
    }

    if (key === "tropo_method") {
      const strVal = typeof val === "string" ? val : "no";
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.tropoMethodLabel")}
            </span>
            {paramBadge(key)}
          </div>
          <SpSelect
            data-testid={controlId}
            value={strVal}
            disabled={locked || isPlanned}
            options={[
              { value: "no", label: "no" },
              { value: "height_correlation", label: "height_correlation" },
              { value: "pyaps", label: "pyaps (ERA5)" },
              { value: "gacos", label: "gacos" },
              { value: "opera", label: t("panels.insarWorkbench.operaTropoLabel") },
            ]}
            onChange={(v) => onUpdateParam(key, v)}
          />
        </div>
      );
    }

    if (key === "inversion_weight_func") {
      const strVal = typeof val === "string" ? val : "var";
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.inversionWeightLabel")}
            </span>
            {paramBadge(key)}
          </div>
          <SpSelect
            data-testid={controlId}
            value={strVal}
            disabled={locked || isPlanned}
            options={[
              { value: "var", label: "var" },
              { value: "fim", label: "fim" },
              { value: "no", label: "no" },
            ]}
            onChange={(v) => onUpdateParam(key, v)}
          />
        </div>
      );
    }

    if (key === "multilook_range" || key === "multilook_azimuth") {
      const defaultVal = key === "multilook_range" ? 10 : 2;
      const numVal = typeof val === "number" && Number.isFinite(val) ? val : defaultVal;
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={controlId} className="text-xs font-medium text-sp-text-secondary">
              {key === "multilook_range"
                ? t("panels.insarWorkbench.burstMultilookRangeLabel")
                : t("panels.insarWorkbench.burstMultilookAzimuthLabel")}
            </label>
            {paramBadge(key)}
          </div>
          <input
            id={controlId}
            type="number"
            data-testid={controlId}
            min={1}
            max={64}
            step={1}
            disabled={locked || isPlanned}
            value={numVal}
            onChange={(e) => {
              const parsed = Number.parseInt(e.target.value, 10);
              if (Number.isFinite(parsed) && parsed >= 1 && parsed <= 64) {
                onUpdateParam(key, parsed);
              }
            }}
            className="eo-settings-input h-8 w-full font-mono text-xs tabular-nums [appearance:textfield] [&::-webkit-outer-spin-button]:appearance-none [&::-webkit-inner-spin-button]:appearance-none"
          />
        </div>
      );
    }

    if (key === "write_rslc" || key === "goldstein_enabled" || key === "geocode_enabled") {
      const isMultiBurstWriteRslc =
        key === "write_rslc" && (burstDraft.extra_burst_pairs?.length ?? 0) > 0;
      const checked = isMultiBurstWriteRslc ? false : Boolean(val);
      const labelKey =
        key === "write_rslc"
          ? "panels.insarWorkbench.burstWriteRslcLabel"
          : key === "goldstein_enabled"
            ? "panels.insarWorkbench.burstGoldsteinEnabledLabel"
            : "panels.insarWorkbench.burstGeocodeEnabledLabel";
      return (
        <div key={key} className="space-y-1 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <label
              htmlFor={controlId}
              title={
                isMultiBurstWriteRslc
                  ? t("panels.insarWorkbench.burstWriteRslcSingleOnlyHint")
                  : key === "write_rslc"
                    ? t("panels.insarWorkbench.burstWriteRslcTooltip")
                    : undefined
              }
              className={cn(
                "flex items-center gap-2 text-xs min-w-0",
                isMultiBurstWriteRslc
                  ? "text-sp-text-muted cursor-not-allowed"
                  : "text-sp-text cursor-pointer",
              )}
            >
              <input
                id={controlId}
                type="checkbox"
                data-testid={controlId}
                disabled={locked || isPlanned || isMultiBurstWriteRslc}
                checked={checked}
                onChange={(e) => onUpdateParam(key, e.target.checked)}
                className="h-3.5 w-3.5 accent-[var(--sp-accent-fill)] disabled:cursor-not-allowed"
              />
              <span className="truncate">{t(labelKey)}</span>
            </label>
            {paramBadge(key)}
          </div>
          {isMultiBurstWriteRslc && (
            <p
              data-testid="insar-param-write-rslc-single-only-hint"
              className="pl-5 text-xs text-sp-text-muted"
            >
              {t("panels.insarWorkbench.burstWriteRslcSingleOnlyHint")}
            </p>
          )}
        </div>
      );
    }

    if (key === "unwrap_method") {
      const strVal = typeof val === "string" ? val : "mcf";
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.burstUnwrapMethodLabel")}
            </span>
            {paramBadge(key)}
          </div>
          <SpSelect
            data-testid={controlId}
            value={strVal}
            disabled={locked || isPlanned}
            options={[
              { value: "mcf", label: t("panels.insarWorkbench.burstUnwrapMethodMcf") },
              {
                value: "quality_guided",
                label: t("panels.insarWorkbench.burstUnwrapMethodQgff"),
              },
            ]}
            onChange={(v) => onUpdateParam(key, v)}
          />
        </div>
      );
    }

    if (key === "goldstein_alpha_mode") {
      const strVal = typeof val === "string" ? val : "adaptive";
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.burstGoldsteinModeLabel")}
            </span>
            {paramBadge(key)}
          </div>
          <SpSelect
            data-testid={controlId}
            value={strVal}
            disabled={locked || isPlanned}
            options={[
              { value: "adaptive", label: t("panels.insarWorkbench.burstGoldsteinModeAdaptive") },
              { value: "fixed", label: t("panels.insarWorkbench.burstGoldsteinModeFixed") },
            ]}
            onChange={(v) => onUpdateParam(key, v)}
          />
        </div>
      );
    }

    if (key === "geocode_resolution_deg") {
      const rawRes =
        typeof val === "number" && Number.isFinite(val) ? val : 0.0002777777777777778;
      const presets: ReadonlyArray<{ value: string; num: number; labelKey: MessageKey }> = [
        { value: "0.000278", num: 0.000278, labelKey: "panels.insarWorkbench.burstGeocodeRes30m" },
        { value: "0.000556", num: 0.000556, labelKey: "panels.insarWorkbench.burstGeocodeRes60m" },
        { value: "0.000833", num: 0.000833, labelKey: "panels.insarWorkbench.burstGeocodeRes90m" },
      ];
      const matched = presets.find((p) => Math.abs(p.num - rawRes) < 1e-5);
      const selectedValue = matched ? matched.value : rawRes.toFixed(6);
      const options = matched
        ? presets.map((p) => ({ value: p.value, label: t(p.labelKey) }))
        : [
            ...presets.map((p) => ({ value: p.value, label: t(p.labelKey) })),
            { value: selectedValue, label: `${selectedValue}°` },
          ];
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.burstGeocodeResLabel")}
            </span>
            {paramBadge(key)}
          </div>
          <SpSelect
            data-testid={controlId}
            value={selectedValue}
            disabled={locked || isPlanned}
            options={options}
            onChange={(v) => {
              const parsed = Number.parseFloat(v);
              if (Number.isFinite(parsed) && parsed >= 0.00005 && parsed <= 0.05) {
                onUpdateParam(key, parsed);
              }
            }}
          />
        </div>
      );
    }

    if (
      key === "goldstein_alpha" ||
      key === "unwrap_coherence_threshold" ||
      key === "unwrap_min_component_pixels" ||
      key === "coherence_threshold" ||
      key === "max_temporal_baseline_days" ||
      key === "max_perp_baseline_m" ||
      key === "k_nearest"
    ) {
      const meta =
        key === "goldstein_alpha"
          ? {
              label: "panels.insarWorkbench.burstGoldsteinAlphaLabel" as MessageKey,
              def: 0.5,
              min: 0,
              max: 1,
              step: 0.05,
              isInt: false,
            }
          : key === "unwrap_coherence_threshold"
            ? {
                label: "panels.insarWorkbench.burstUnwrapCohLabel" as MessageKey,
                def: 0.25,
                min: 0,
                max: 0.95,
                step: 0.05,
                isInt: false,
              }
            : key === "coherence_threshold"
              ? {
                  label: "panels.insarWorkbench.sbasCoherenceThresholdLabel" as MessageKey,
                  def: 0.25,
                  min: 0,
                  max: 0.95,
                  step: 0.05,
                  isInt: false,
                }
              : key === "max_temporal_baseline_days"
                ? {
                    label: "panels.insarWorkbench.sbasMaxTemporalLabel" as MessageKey,
                    def: 60,
                    min: 6,
                    max: 730,
                    step: 6,
                    isInt: false,
                  }
                : key === "max_perp_baseline_m"
                  ? {
                      label: "panels.insarWorkbench.sbasMaxPerpLabel" as MessageKey,
                      def: 200,
                      min: 10,
                      max: 2000,
                      step: 10,
                      isInt: false,
                    }
                  : key === "k_nearest"
                    ? {
                        label: "panels.insarWorkbench.sbasKNearestLabel" as MessageKey,
                        def: 3,
                        min: 1,
                        max: 20,
                        step: 1,
                        isInt: true,
                      }
                    : {
                        label: "panels.insarWorkbench.burstUnwrapMinPxLabel" as MessageKey,
                        def: 64,
                        min: 1,
                        max: 10000,
                        step: 16,
                        isInt: true,
                      };
      const numVal = typeof val === "number" && Number.isFinite(val) ? val : meta.def;
      return (
        <div key={key} className="space-y-1.5 py-2 border-b border-sp-divider/60">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={controlId} className="text-xs font-medium text-sp-text-secondary">
              {t(meta.label)}
            </label>
            {paramBadge(key)}
          </div>
          <input
            id={controlId}
            type="number"
            data-testid={controlId}
            min={meta.min}
            max={meta.max}
            step={meta.step}
            disabled={locked || isPlanned}
            value={numVal}
            onChange={(e) => {
              const parsed = meta.isInt
                ? Number.parseInt(e.target.value, 10)
                : Number.parseFloat(e.target.value);
              if (Number.isFinite(parsed) && parsed >= meta.min && parsed <= meta.max) {
                onUpdateParam(key, parsed);
              }
            }}
            className="eo-settings-input h-8 w-full font-mono text-xs tabular-nums [appearance:textfield] [&::-webkit-outer-spin-button]:appearance-none [&::-webkit-inner-spin-button]:appearance-none"
          />
        </div>
      );
    }

    const fallbackLabel =
      key === "mode_quality_contract_version"
        ? t("panels.insarWorkbench.paramModeQualityContractVersion")
        : key;
    return (
      <div key={key} className="flex items-center justify-between gap-2 py-2 border-b border-sp-divider/60 text-xs">
        <span
          className={cn(
            "text-sp-text-secondary truncate",
            fallbackLabel === key && "font-mono",
          )}
        >
          {fallbackLabel}
        </span>
        <div className="flex items-center gap-2 shrink-0">
          <span className="font-mono text-sp-text">{String(val ?? "—")}</span>
          {paramBadge(key)}
        </div>
      </div>
    );
  };

  const nodeParamKeys = Array.from(
    new Set([...node.locked_params, ...Object.keys(node.default_params), ...node.affected_param_keys]),
  ).filter((k) => !(isPlanned && k === "engine_support_state"));

  const isRemoteComputeMounted =
    activeL2Engine === "remote_ssh_slurm" && node.layer === "L2";

  const renderNodeActionCta = () => {
    if (isRemoteComputeMounted) {
      return (
        <InsarRemoteComputePanel
          key={projectId ?? "no-project"}
          projectId={projectId}
          projectRoot={projectRoot}
          projectAoiBbox={projectAoiBbox}
          activeRecipeId={activeRecipeId ?? recipe.recipe_id}
          remoteComputeBinding={remoteComputeBinding}
          onPullbackComplete={onRemotePullbackComplete}
        />
      );
    }

    if (isPlanned) {
      return (
        <div
          data-testid="insar-planned-engine-banner"
          className="space-y-2 border-b border-sp-divider pb-3 text-xs"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="text-sp-text-muted">
              {t("panels.insarWorkbench.engineStateLabel")}
            </span>
            <span className="inline-flex items-center rounded-sp-sm border border-dashed border-sp-text-muted/50 bg-sp-card px-2 py-0.5 font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.engineStatePlannedRust")}
            </span>
          </div>
          <p className="text-sp-text-secondary leading-relaxed">
            {t(recipe.description_key as MessageKey)}
          </p>
        </div>
      );
    }

    if (isSop01) {
      const isNisarPair =
        isNisarGslcH5Path(burstDraft.master_tiff) &&
        isNisarGslcH5Path(burstDraft.secondary_tiff);
      const hasRequiredBurst =
        isNisarPair ||
        Boolean(
          burstDraft.master_tiff?.trim() &&
            burstDraft.master_xml?.trim() &&
            burstDraft.secondary_tiff?.trim() &&
            burstDraft.secondary_xml?.trim(),
        );
      const extraPairs = burstDraft.extra_burst_pairs ?? [];
      const hasTooManyExtraPairs = extraPairs.length > 8;
      const incompleteExtraPairIdx = extraPairs.findIndex((p) => {
        const vals = [
          p.master_tiff.trim(),
          p.master_xml.trim(),
          p.secondary_tiff.trim(),
          p.secondary_xml.trim(),
        ];
        const filled = vals.filter(Boolean).length;
        return filled > 0 && filled < 4;
      });
      const hasEmptyExtraPair = extraPairs.some(
        (p) =>
          !p.master_tiff.trim() &&
          !p.master_xml.trim() &&
          !p.secondary_tiff.trim() &&
          !p.secondary_xml.trim(),
      );
      const extraPairValidationError = hasTooManyExtraPairs
        ? t("panels.insarWorkbench.burstExtraPairLimitErr")
        : incompleteExtraPairIdx >= 0
          ? t("panels.insarWorkbench.burstExtraPairIncompleteErr", {
              n: String(incompleteExtraPairIdx + 2),
            })
          : hasEmptyExtraPair
            ? t("panels.insarWorkbench.burstExtraPairIncompleteErr", {
                n: String(
                  extraPairs.findIndex(
                    (p) =>
                      !p.master_tiff.trim() &&
                      !p.master_xml.trim() &&
                      !p.secondary_tiff.trim() &&
                      !p.secondary_xml.trim(),
                  ) + 2,
                ),
              })
            : null;
      const swGroups = burstDraft.subswath_groups ?? [];
      let subswathGroupsValidationError: string | null = null;
      if (swGroups.length === 1) {
        subswathGroupsValidationError = t("panels.insarWorkbench.subswathGroupsMinHint");
      } else {
        for (const grp of swGroups) {
          if (grp.pairs.length === 0) {
            subswathGroupsValidationError = t(
              "panels.insarWorkbench.subswathGroupPairIncompleteErr",
              { subswath: grp.subswath, n: "1" },
            );
            break;
          }
          const badIdx = grp.pairs.findIndex(
            (p) =>
              !p.master_tiff.trim() ||
              !p.master_xml.trim() ||
              !p.secondary_tiff.trim() ||
              !p.secondary_xml.trim(),
          );
          if (badIdx >= 0) {
            subswathGroupsValidationError = t(
              "panels.insarWorkbench.subswathGroupPairIncompleteErr",
              { subswath: grp.subswath, n: String(badIdx + 1) },
            );
            break;
          }
        }
      }
      const burstInputsValid =
        hasRequiredBurst && !extraPairValidationError && !subswathGroupsValidationError;
      const renderBurstPathRow = (
        field: BurstStringPathKey,
        labelKey: MessageKey,
        exts: string[],
      ) => (
        <div key={field} className="space-y-1">
          <label
            htmlFor={`insar-burst-input-${field}`}
            className="block text-xs font-medium text-sp-text-secondary"
          >
            {t(labelKey)}
          </label>
          <div className="flex items-center gap-1.5">
            <input
              id={`insar-burst-input-${field}`}
              type="text"
              data-testid={`insar-burst-input-${field}`}
              value={burstDraft[field] ?? ""}
              onChange={(e) => setBurstField(field, e.target.value)}
              className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs"
            />
            <button
              type="button"
              data-testid={`insar-burst-browse-${field}`}
              onClick={() => void browseBurstFile(field, exts)}
              className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0"
            >
              {t("panels.insarWorkbench.burstBrowseFileBtn")}
            </button>
          </div>
        </div>
      );

      if (node.node_id === "l1_rslc_select") {
        return (
          <div data-testid="insar-burst-pair-form" className="space-y-2.5">
            {renderBurstPathRow(
              "master_tiff",
              "panels.insarWorkbench.burstMasterTiffLabel",
              ["tiff", "tif", "h5", "hdf5"],
            )}
            {renderBurstPathRow(
              "master_xml",
              "panels.insarWorkbench.burstMasterXmlLabel",
              ["xml"],
            )}
            {renderBurstPathRow(
              "secondary_tiff",
              "panels.insarWorkbench.burstSecondaryTiffLabel",
              ["tiff", "tif", "h5", "hdf5"],
            )}
            {renderBurstPathRow(
              "secondary_xml",
              "panels.insarWorkbench.burstSecondaryXmlLabel",
              ["xml"],
            )}
            {(burstDraft.extra_burst_pairs ?? []).map((pair, idx) => (
              <div
                key={`extra-burst-${idx}`}
                data-testid={`insar-burst-extra-pair-${idx}`}
                className="rounded-sp-sm border border-sp-line bg-sp-card p-2 space-y-1.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium text-sp-text-secondary">
                    {t("panels.insarWorkbench.burstExtraPairTitle", { n: String(idx + 2) })}
                  </span>
                  <button
                    type="button"
                    data-testid={`insar-burst-remove-extra-${idx}`}
                    onClick={() => {
                      updateBurstDraft((prev) => ({
                        ...prev,
                        extra_burst_pairs: (prev.extra_burst_pairs ?? []).filter(
                          (_, i) => i !== idx,
                        ),
                      }), { structural: true });
                    }}
                    className="text-xs text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                  >
                    {t("panels.insarWorkbench.burstRemoveExtraPairBtn")}
                  </button>
                </div>
                {(
                  [
                    ["master_tiff", "panels.insarWorkbench.burstMasterTiffLabel"],
                    ["master_xml", "panels.insarWorkbench.burstMasterXmlLabel"],
                    ["secondary_tiff", "panels.insarWorkbench.burstSecondaryTiffLabel"],
                    ["secondary_xml", "panels.insarWorkbench.burstSecondaryXmlLabel"],
                  ] as const
                ).map(([k, lbl]) => (
                  <input
                    key={k}
                    type="text"
                    placeholder={t(lbl)}
                    aria-label={t(lbl)}
                    data-testid={`insar-burst-extra-${idx}-${k}`}
                    value={pair[k]}
                    onChange={(e) => {
                      const val = e.target.value;
                      updateBurstDraft((prev) => {
                        const nextPairs = (prev.extra_burst_pairs ?? []).slice();
                        if (!nextPairs[idx]) return prev;
                        nextPairs[idx] = { ...nextPairs[idx], [k]: val };
                        return { ...prev, extra_burst_pairs: nextPairs };
                      });
                    }}
                    className="eo-settings-input h-7 w-full font-mono text-xs"
                  />
                ))}
              </div>
            ))}
            {(burstDraft.extra_burst_pairs?.length ?? 0) < 8 && (
              <button
                type="button"
                data-testid="insar-burst-add-extra-btn"
                onClick={() => {
                  updateBurstDraft((prev) => ({
                    ...prev,
                    extra_burst_pairs: [
                      ...(prev.extra_burst_pairs ?? []),
                      { master_tiff: "", master_xml: "", secondary_tiff: "", secondary_xml: "" },
                    ],
                  }), { structural: true });
                }}
                className="eo-settings-btn-secondary h-7 w-full justify-center px-2 text-xs"
              >
                {t("panels.insarWorkbench.burstAddExtraPairBtn")}
              </button>
            )}
            <div
              data-testid="insar-subswath-groups-section"
              className="rounded-sp-sm border border-sp-line bg-sp-card/60 p-2 space-y-2"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-medium text-sp-text-secondary">
                  {t("panels.insarWorkbench.subswathGroupsTitle")}
                </span>
                {(burstDraft.subswath_groups?.length ?? 0) > 0 && (
                  <span
                    data-testid="insar-subswath-summary-badge"
                    className="rounded-sp-sm bg-sp-accent/10 px-1.5 py-0.5 text-xs font-mono text-sp-accent whitespace-nowrap shrink-0"
                  >
                    {(burstDraft.subswath_groups ?? [])
                      .map((g) => `${g.subswath}\u00d7${g.pairs.length}`)
                      .join(" \u00b7 ")}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                {(["IW1", "IW2", "IW3"] as const).map((sw) => {
                  const active = (burstDraft.subswath_groups ?? []).some(
                    (g) => g.subswath === sw,
                  );
                  return (
                    <button
                      key={sw}
                      type="button"
                      data-testid={`insar-subswath-toggle-${sw}`}
                      onClick={() => {
                        const shouldPrefill = detectPrimarySubswath() === sw;
                        updateBurstDraft(
                          (prev) => {
                            const cur = prev.subswath_groups ?? [];
                            const isAct = cur.some((g) => g.subswath === sw);
                            const next = isAct
                              ? cur.filter((g) => g.subswath !== sw)
                              : [
                                  ...cur,
                                  {
                                    subswath: sw,
                                    pairs: [
                                      {
                                        master_tiff: shouldPrefill
                                          ? (prev.master_tiff ?? "")
                                          : "",
                                        master_xml: shouldPrefill ? (prev.master_xml ?? "") : "",
                                        secondary_tiff: shouldPrefill
                                          ? (prev.secondary_tiff ?? "")
                                          : "",
                                        secondary_xml: shouldPrefill
                                          ? (prev.secondary_xml ?? "")
                                          : "",
                                      },
                                    ],
                                  },
                                ].sort((a, b) => a.subswath.localeCompare(b.subswath));
                            return { ...prev, subswath_groups: next };
                          },
                          { structural: true },
                        );
                      }}
                      className={`h-6 flex-1 rounded-sp-sm border text-xs font-mono cursor-pointer transition-colors ${
                        active
                          ? "border-sp-accent bg-sp-accent/15 text-sp-accent font-medium"
                          : "border-sp-line bg-sp-card text-sp-text-muted hover:text-sp-text"
                      }`}
                    >
                      {sw}
                    </button>
                  );
                })}
              </div>
              {(burstDraft.subswath_groups ?? []).map((grp, gIdx) => (
                <div
                  key={grp.subswath}
                  data-testid={`insar-subswath-group-${grp.subswath}`}
                  className="space-y-1.5 border-t border-sp-line/70 pt-1.5"
                >
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-mono font-medium text-sp-text-secondary">
                      {t("panels.insarWorkbench.subswathGroupCount", {
                        subswath: grp.subswath,
                        count: String(grp.pairs.length),
                      })}
                    </span>
                    <div className="flex items-center gap-1.5">
                      {grp.pairs.length < 9 && (
                        <button
                          type="button"
                          data-testid={`insar-subswath-add-pair-${grp.subswath}`}
                          onClick={() => {
                            updateBurstDraft(
                              (prev) => {
                                const next = (prev.subswath_groups ?? []).slice();
                                if (!next[gIdx]) return prev;
                                next[gIdx] = {
                                  ...next[gIdx],
                                  pairs: [
                                    ...next[gIdx].pairs,
                                    {
                                      master_tiff: "",
                                      master_xml: "",
                                      secondary_tiff: "",
                                      secondary_xml: "",
                                    },
                                  ],
                                };
                                return { ...prev, subswath_groups: next };
                              },
                              { structural: true },
                            );
                          }}
                          className="text-xs text-sp-accent hover:underline cursor-pointer"
                        >
                          {t("panels.insarWorkbench.subswathAddPairBtn")}
                        </button>
                      )}
                      <button
                        type="button"
                        data-testid={`insar-subswath-remove-${grp.subswath}`}
                        onClick={() => {
                          updateBurstDraft(
                            (prev) => ({
                              ...prev,
                              subswath_groups: (prev.subswath_groups ?? []).filter(
                                (g) => g.subswath !== grp.subswath,
                              ),
                            }),
                            { structural: true },
                          );
                        }}
                        className="text-xs text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                      >
                        {t("panels.insarWorkbench.burstRemoveExtraPairBtn")}
                      </button>
                    </div>
                  </div>
                  {grp.pairs.map((pair, pIdx) => (
                    <div
                      key={`${grp.subswath}-pair-${pIdx}`}
                      data-testid={`insar-subswath-${grp.subswath}-pair-${pIdx}`}
                      className="rounded-sp-sm border border-sp-line/60 bg-sp-canvas/70 p-1.5 space-y-1"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-xs text-sp-text-muted font-mono">
                          {`${grp.subswath} #${pIdx + 1}`}
                        </span>
                        {grp.pairs.length > 1 && (
                          <button
                            type="button"
                            data-testid={`insar-subswath-${grp.subswath}-remove-pair-${pIdx}`}
                            onClick={() => {
                              updateBurstDraft(
                                (prev) => {
                                  const next = (prev.subswath_groups ?? []).slice();
                                  if (!next[gIdx]) return prev;
                                  next[gIdx] = {
                                    ...next[gIdx],
                                    pairs: next[gIdx].pairs.filter((_, i) => i !== pIdx),
                                  };
                                  return { ...prev, subswath_groups: next };
                                },
                                { structural: true },
                              );
                            }}
                            className="text-xs text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                          >
                            {t("panels.insarWorkbench.burstRemoveExtraPairBtn")}
                          </button>
                        )}
                      </div>
                      {(
                        [
                          ["master_tiff", "panels.insarWorkbench.subswathFieldRefTiff", "panels.insarWorkbench.burstMasterTiffLabel", ["tiff", "tif"]],
                          ["master_xml", "panels.insarWorkbench.subswathFieldRefXml", "panels.insarWorkbench.burstMasterXmlLabel", ["xml"]],
                          ["secondary_tiff", "panels.insarWorkbench.subswathFieldSecTiff", "panels.insarWorkbench.burstSecondaryTiffLabel", ["tiff", "tif"]],
                          ["secondary_xml", "panels.insarWorkbench.subswathFieldSecXml", "panels.insarWorkbench.burstSecondaryXmlLabel", ["xml"]],
                        ] as const
                      ).map(([fieldKey, shortLblKey, fullLblKey, exts]) => {
                        const inputId = `insar-subswath-${grp.subswath}-pair-${pIdx}-${fieldKey}`;
                        return (
                          <div key={fieldKey} className="flex items-center gap-1">
                            <label
                              htmlFor={inputId}
                              className="w-14 shrink-0 text-xs text-sp-text-muted"
                            >
                              {t(shortLblKey)}
                            </label>
                            <EndVisiblePathInput
                              id={inputId}
                              placeholder={t(fullLblKey)}
                              aria-label={`${grp.subswath} #${pIdx + 1} ${t(fullLblKey)}`}
                              data-testid={inputId}
                              value={pair[fieldKey]}
                              onChange={(e) => {
                                const next = (burstDraft.subswath_groups ?? []).slice();
                                const nextPairs = grp.pairs.slice();
                                nextPairs[pIdx] = { ...pair, [fieldKey]: e.target.value };
                                next[gIdx] = { ...grp, pairs: nextPairs };
                                updateBurstDraft({ ...burstDraft, subswath_groups: next });
                              }}
                              className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs"
                            />
                            <button
                              type="button"
                              data-testid={`insar-subswath-${grp.subswath}-pair-${pIdx}-browse-${fieldKey}`}
                              onClick={() =>
                                void browseSubswathBurstFile(grp.subswath, pIdx, fieldKey, [...exts])
                              }
                              className="eo-settings-btn-secondary h-7 px-1.5 text-xs shrink-0"
                            >
                              {t("panels.insarWorkbench.burstBrowseFileBtn")}
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  ))}
                </div>
              ))}
            </div>
            {extraPairValidationError && (
              <p
                data-testid="insar-burst-extra-validation-error"
                className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
              >
                {extraPairValidationError}
              </p>
            )}
            {subswathGroupsValidationError && (
              <p
                data-testid="insar-subswath-validation-error"
                className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
              >
                {subswathGroupsValidationError}
              </p>
            )}
            <div className="flex items-center gap-2 pt-1">
              {onUpdateLocalBurstInputs && (
                <button
                  type="button"
                  data-testid="insar-burst-save-inputs-btn"
                  disabled={Boolean(extraPairValidationError || subswathGroupsValidationError)}
                  onClick={() => {
                    void persistBurstInputs(burstDraft);
                  }}
                  className="eo-settings-btn-secondary h-7 px-2.5 text-xs disabled:opacity-45"
                >
                  {t("panels.insarWorkbench.burstSaveInputsBtn")}
                </button>
              )}
              {onPreflightLocalBurst && (
                <button
                  type="button"
                  data-testid="insar-burst-preflight-btn"
                  disabled={!burstInputsValid || localBurstPreflightBusy}
                  onClick={() => void onPreflightLocalBurst(burstDraft)}
                  className="eo-settings-btn-primary h-7 px-2.5 text-xs disabled:opacity-45"
                >
                  {localBurstPreflightBusy
                    ? t("panels.insarWorkbench.burstPreflightRunning")
                    : t("panels.insarWorkbench.burstPreflightBtn")}
                </button>
              )}
            </div>
            {localBurstPreflightResult && (
              <p
                data-testid="insar-burst-preflight-ok"
                className="rounded-sp-sm bg-sp-success-bg px-2.5 py-1.5 text-xs text-sp-success-text"
              >
                {t("panels.insarWorkbench.burstPreflightOk", {
                  subswath: localBurstPreflightResult.plan.subswath,
                  pol: localBurstPreflightResult.plan.polarization,
                  h: String(localBurstPreflightResult.plan.output_height),
                  w: String(localBurstPreflightResult.plan.output_width),
                  days: localBurstPreflightResult.plan.temporal_baseline_days.toFixed(1),
                })}
              </p>
            )}
            {localBurstPreflightError && (
              <p
                data-testid="insar-burst-preflight-error"
                className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
              >
                {localBurstPreflightError}
              </p>
            )}
          </div>
        );
      }

      if (node.node_id === "l1_dem_orbit") {
        return (
          <div data-testid="insar-burst-dem-orbit-form" className="space-y-2.5">
            {renderBurstPathRow(
              "dem_path",
              "panels.insarWorkbench.burstDemPathLabel",
              ["tif", "tiff"],
            )}
            {renderBurstPathRow(
              "master_eof",
              "panels.insarWorkbench.burstMasterEofLabel",
              ["EOF", "eof", "xml"],
            )}
            {renderBurstPathRow(
              "secondary_eof",
              "panels.insarWorkbench.burstSecondaryEofLabel",
              ["EOF", "eof", "xml"],
            )}
            <p className="text-xs text-sp-text-muted leading-relaxed">
              {t("panels.insarWorkbench.burstFallbackHint")}
            </p>
            {onUpdateLocalBurstInputs && (
              <button
                type="button"
                data-testid="insar-burst-save-dem-btn"
                disabled={Boolean(subswathGroupsValidationError)}
                onClick={() => void persistBurstInputs(burstDraft)}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs disabled:opacity-45"
              >
                {t("panels.insarWorkbench.burstSaveInputsBtn")}
              </button>
            )}
          </div>
        );
      }

      if (node.node_id === "l2_local_coreg_ifg") {
        const hasExtra =
          (burstDraft.extra_burst_pairs?.length ?? 0) > 0 ||
          (burstDraft.subswath_groups ?? []).some((g) => g.pairs.length > 1);
        return (
          <div className="space-y-2">
            {onRunLocalBurst && (
              <button
                type="button"
                data-testid="insar-burst-run-btn"
                disabled={!burstInputsValid || localBurstRunning}
                onClick={() => void onRunLocalBurst(burstDraft)}
                className="eo-settings-btn-secondary h-8 w-full justify-center px-3 text-xs disabled:opacity-45"
              >
                {localBurstRunning
                  ? t("panels.insarWorkbench.burstRunningBtn")
                  : t("panels.insarWorkbench.burstRunBtn")}
              </button>
            )}
            {hasExtra && (
              <label
                title={t("panels.insarWorkbench.burstEsdEnabledHint")}
                className="flex items-center gap-2 text-xs text-sp-text-secondary cursor-pointer select-none"
              >
                <input
                  type="checkbox"
                  data-testid="insar-burst-esd-toggle"
                  disabled={Boolean(subswathGroupsValidationError)}
                  checked={burstDraft.esd_enabled ?? true}
                  onChange={(e) => {
                    const next: LocalBurstPairInputs = {
                      ...burstDraft,
                      esd_enabled: e.target.checked,
                    };
                    updateBurstDraft(next);
                    if (!hasInvalidSubswathGroups(next)) {
                      void persistBurstInputs(next);
                    }
                  }}
                  className="h-3.5 w-3.5 accent-sp-accent-fill disabled:opacity-45"
                />
                <span>{t("panels.insarWorkbench.burstEsdEnabledLabel")}</span>
              </label>
            )}
            {showNisarStreamingControls && (
              <NisarGslcStreamingControls
                streamingMode={Boolean(
                  effectiveParams.streaming_mode ?? NISAR_GSLC_STREAMING_DEFAULTS.streaming_mode,
                )}
                ramBudgetMb={
                  typeof effectiveParams.ram_budget_mb === "number"
                    ? effectiveParams.ram_budget_mb
                    : NISAR_GSLC_STREAMING_DEFAULTS.ram_budget_mb
                }
                tileSize={
                  typeof effectiveParams.tile_size === "number"
                    ? effectiveParams.tile_size
                    : NISAR_GSLC_STREAMING_DEFAULTS.tile_size
                }
                tileOverlap={
                  typeof effectiveParams.tile_overlap === "number"
                    ? effectiveParams.tile_overlap
                    : NISAR_GSLC_STREAMING_DEFAULTS.tile_overlap
                }
                unwrapperBackend={
                  (typeof effectiveParams.unwrapper_backend === "string"
                    ? effectiveParams.unwrapper_backend
                    : NISAR_GSLC_STREAMING_DEFAULTS.unwrapper_backend) as NisarGslcUnwrapperBackend
                }
                disabled={localBurstRunning}
                onChange={(patch) => {
                  for (const [k, v] of Object.entries(patch)) {
                    onUpdateParam(k, v);
                  }
                }}
              />
            )}
          </div>
        );
      }
    }

    if (isSop02) {
      const isCompleteEpoch = isCompleteSbasEpochOrNisarH5;
      const isBlankEpoch = isBlankLocalSbasEpoch;
      const validEpochs = sbasDraft.epochs.filter(isCompleteEpoch);
      const canRunSbas = validEpochs.length >= 2;
      const updateSbasDraftLocal = (
        updater:
          | LocalSbasStackInputs
          | ((prev: LocalSbasStackInputs) => LocalSbasStackInputs),
        opts?: { structural?: boolean },
      ): LocalSbasStackInputs => {
        const next =
          typeof updater === "function" ? updater(sbasDraftRef.current) : updater;
        sbasDraftRevRef.current += 1;
        sbasDraftDirtyRef.current = true;
        if (opts?.structural) {
          sbasBrowseGenRef.current += 1;
        }
        sbasDraftRef.current = next;
        setSbasDraft(next);
        return next;
      };
      const persistSbas = async (next: LocalSbasStackInputs): Promise<void> => {
        const updated = updateSbasDraftLocal(next);
        const hasHalfFilled = updated.epochs.some(
          (ep) => !isCompleteEpoch(ep) && !isBlankEpoch(ep),
        );
        if (hasHalfFilled || !onUpdateLocalSbasInputs) {
          return;
        }
        const filteredEpochs = updated.epochs.filter(isCompleteEpoch);
        const hasUnsavedLocalRows = filteredEpochs.length !== updated.epochs.length;
        const callProjectId = activeProjectIdRef.current;
        const savedRev = sbasDraftRevRef.current;
        try {
          const ok = await onUpdateLocalSbasInputs(
            normalizeSbasInputsForBackend({
              ...updated,
              epochs: filteredEpochs,
            }),
          );
          if (mountedRef.current && activeProjectIdRef.current === callProjectId) {
            if (ok === false) {
              sbasDraftDirtyRef.current = true;
            } else if (sbasDraftRevRef.current === savedRev && !hasUnsavedLocalRows) {
              sbasDraftDirtyRef.current = false;
            }
          }
        } catch {
          if (mountedRef.current && activeProjectIdRef.current === callProjectId) {
            sbasDraftDirtyRef.current = true;
          }
        }
      };
      const browseSbasSubswathFile = async (
        epIdx: number,
        swCode: "IW1" | "IW2" | "IW3",
        burstIdx: number,
        field: "tiff_path" | "xml_path" | "eof_path",
        exts: string[],
      ) => {
        if (!isTauriDesktopHost()) return;
        const startProjectId = activeProjectIdRef.current;
        const startGen = ++sbasBrowseGenRef.current;
        const startRev = sbasDraftRevRef.current;
        const picked = await pickLocalBurstFilePath(exts);
        if (!picked) return;
        if (
          !mountedRef.current ||
          activeProjectIdRef.current !== startProjectId ||
          sbasBrowseGenRef.current !== startGen ||
          sbasDraftRevRef.current !== startRev
        ) {
          return;
        }
        const curEpochs = sbasDraftRef.current.epochs.slice();
        const ep = curEpochs[epIdx];
        if (!ep) return;
        const nextSw = (ep.subswaths ?? []).map((sw) => {
          if (sw.subswath !== swCode) return sw;
          const nextBursts = sw.bursts.slice();
          if (!nextBursts[burstIdx]) return sw;
          nextBursts[burstIdx] = {
            ...nextBursts[burstIdx],
            [field]: field === "eof_path" ? picked || null : picked,
          };
          return { ...sw, bursts: nextBursts };
        });
        curEpochs[epIdx] = { ...ep, subswaths: nextSw };
        void persistSbas({ ...sbasDraftRef.current, epochs: curEpochs });
      };
      if (node.node_id === "l1_rslc_pool") {
        return (
          <div data-testid="insar-sbas-epoch-form" className="space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-sp-text-secondary">
                {t("panels.insarWorkbench.sbasEpochPoolTitle")}
              </span>
              <button
                type="button"
                data-testid="insar-sbas-add-epoch-btn"
                onClick={() =>
                  updateSbasDraftLocal(
                    (prev) => ({
                      ...prev,
                      epochs: [
                        ...prev.epochs,
                        { date: null, tiff_path: "", xml_path: "", eof_path: null },
                      ],
                    }),
                    { structural: true },
                  )
                }
                className="eo-settings-btn-secondary h-7 px-2 text-xs"
              >
                {t("panels.insarWorkbench.sbasAddEpochBtn")}
              </button>
            </div>
            {sbasDraft.epochs.map((ep, idx) => {
              const epSubswaths = ep.subswaths ?? [];
              const hasMultiSw = epSubswaths.length > 0;
              const isNisarRow = !hasMultiSw && isNisarGslcH5Path(ep.tiff_path);
              const isSwExpanded = expandedSbasEpochSubswaths[idx] ?? hasMultiSw;
              const singleFileFields = isNisarRow
                ? ([["tiff_path", "TIFF / .h5", ["tiff", "tif", "h5", "hdf5"]]] as const)
                : (
                    [
                      ["tiff_path", "TIFF / .h5", ["tiff", "tif", "h5", "hdf5"]],
                      ["xml_path", "XML", ["xml"]],
                      ["eof_path", "EOF", ["eof", "EOF"]],
                    ] as const
                  );
              return (
              <div
                key={`sbas-epoch-${idx}`}
                data-testid={`insar-sbas-epoch-${idx}`}
                className="rounded-sp-sm border border-sp-line bg-sp-card p-2 space-y-1.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium text-sp-text-secondary">
                    {t("panels.insarWorkbench.sbasEpochLabel", { n: String(idx + 1) })}
                  </span>
                  <button
                    type="button"
                    data-testid={`insar-sbas-remove-epoch-${idx}`}
                    onClick={() => {
                      sbasBrowseGenRef.current += 1;
                      void persistSbas({
                        ...sbasDraftRef.current,
                        epochs: sbasDraftRef.current.epochs.filter((_, i) => i !== idx),
                      });
                    }}
                    className="text-xs text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                  >
                    {t("panels.insarWorkbench.sbasRemoveEpochBtn")}
                  </button>
                </div>
                {!hasMultiSw &&
                  singleFileFields.map(([field, placeholder, exts]) => (
                    <div key={field} className="flex items-center gap-1.5">
                      <input
                        type="text"
                        data-testid={`insar-sbas-epoch-${idx}-${field}`}
                        value={ep[field] ?? ""}
                        placeholder={placeholder}
                        onChange={(e) => {
                          const nextEpochs = sbasDraftRef.current.epochs.slice();
                          nextEpochs[idx] = {
                            ...nextEpochs[idx],
                            [field]: field === "eof_path" ? e.target.value || null : e.target.value,
                          };
                          updateSbasDraftLocal({ ...sbasDraftRef.current, epochs: nextEpochs });
                        }}
                        onBlur={(e) => {
                          const nextEpochs = sbasDraftRef.current.epochs.slice();
                          nextEpochs[idx] = {
                            ...nextEpochs[idx],
                            [field]: field === "eof_path" ? e.target.value || null : e.target.value,
                          };
                          persistSbas({ ...sbasDraftRef.current, epochs: nextEpochs });
                        }}
                        className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs"
                      />
                      <button
                        type="button"
                        onClick={() => {
                          if (!isTauriDesktopHost()) return;
                          const startProjectId = activeProjectIdRef.current;
                          const startGen = ++sbasBrowseGenRef.current;
                          const startRev = sbasDraftRevRef.current;
                          void pickLocalBurstFilePath([...exts]).then((picked) => {
                            if (
                              !picked ||
                              !mountedRef.current ||
                              activeProjectIdRef.current !== startProjectId ||
                              sbasBrowseGenRef.current !== startGen ||
                              sbasDraftRevRef.current !== startRev
                            ) {
                              return;
                            }
                            const nextEpochs = sbasDraftRef.current.epochs.slice();
                            nextEpochs[idx] = { ...nextEpochs[idx], [field]: picked };
                            void persistSbas({ ...sbasDraftRef.current, epochs: nextEpochs });
                          });
                        }}
                        className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0"
                      >
                        {t("panels.insarWorkbench.burstBrowseFileBtn")}
                      </button>
                    </div>
                  ))}
                {isNisarRow && (
                  <div
                    data-testid={`insar-sbas-epoch-${idx}-nisar-self-contained`}
                    className="text-xs text-sp-text-muted"
                  >
                    {t("panels.insarWorkbench.sbasNisarSelfContainedHint")}
                  </div>
                )}
                <div className="pt-0.5">
                  <button
                    type="button"
                    data-testid={`insar-sbas-epoch-${idx}-subswaths-toggle`}
                    aria-expanded={isSwExpanded}
                    onClick={() =>
                      setExpandedSbasEpochSubswaths((prev) => ({
                        ...prev,
                        [idx]: !(prev[idx] ?? hasMultiSw),
                      }))
                    }
                    className="text-xs text-sp-text-muted hover:text-sp-text cursor-pointer"
                  >
                    {t("panels.insarWorkbench.sbasMultiSubswathToggle")}
                  </button>
                  {isSwExpanded && (
                    <div
                      data-testid={`insar-sbas-epoch-${idx}-subswaths-panel`}
                      className="mt-1.5 space-y-1.5 rounded-sp-sm border border-sp-line/70 bg-sp-canvas/60 p-2"
                    >
                      <div className="flex flex-wrap items-center gap-1.5">
                        {(["IW1", "IW2", "IW3"] as const).map((swCode) => {
                          const active = epSubswaths.some((g) => g.subswath === swCode);
                          return (
                            <button
                              key={swCode}
                              type="button"
                              data-testid={`insar-sbas-epoch-${idx}-sw-toggle-${swCode}`}
                              onClick={() => {
                                const nextEpochs = sbasDraftRef.current.epochs.slice();
                                const cur = nextEpochs[idx];
                                if (!cur) return;
                                const curSw = cur.subswaths ?? [];
                                const nextSw: LocalSbasEpochSubswath[] = active
                                  ? curSw.filter((g) => g.subswath !== swCode)
                                  : [
                                      ...curSw,
                                      {
                                        subswath: swCode,
                                        bursts: [{ tiff_path: "", xml_path: "", eof_path: null }],
                                      },
                                    ].sort((a, b) => a.subswath.localeCompare(b.subswath));
                                nextEpochs[idx] = { ...cur, subswaths: nextSw };
                                sbasBrowseGenRef.current += 1;
                                void persistSbas({ ...sbasDraftRef.current, epochs: nextEpochs });
                              }}
                              className={cn(
                                "h-6 rounded-sp-sm border px-2 text-xs font-mono cursor-pointer",
                                active
                                  ? "border-sp-accent bg-sp-accent/15 text-sp-accent"
                                  : "border-sp-line bg-sp-card text-sp-text-muted hover:text-sp-text",
                              )}
                            >
                              {swCode}
                            </button>
                          );
                        })}
                      </div>
                      {epSubswaths.length === 1 && (
                        <p className="text-xs text-sp-text-muted">
                          {t("panels.insarWorkbench.sbasMultiSubswathHint")}
                        </p>
                      )}
                      {epSubswaths.map((sw) => (
                        <div
                          key={`${idx}-${sw.subswath}`}
                          data-testid={`insar-sbas-epoch-${idx}-sw-${sw.subswath}`}
                          className="space-y-1 rounded-sp-sm border border-sp-line/60 bg-sp-card p-1.5"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="font-mono text-xs font-medium text-sp-text-secondary">
                              {sw.subswath}
                            </span>
                            {sw.bursts.length < 9 && (
                              <button
                                type="button"
                                data-testid={`insar-sbas-epoch-${idx}-sw-${sw.subswath}-add-burst`}
                                onClick={() => {
                                  const nextEpochs = sbasDraftRef.current.epochs.slice();
                                  const cur = nextEpochs[idx];
                                  if (!cur) return;
                                  nextEpochs[idx] = {
                                    ...cur,
                                    subswaths: (cur.subswaths ?? []).map((g) =>
                                      g.subswath === sw.subswath
                                        ? {
                                            ...g,
                                            bursts: [
                                              ...g.bursts,
                                              { tiff_path: "", xml_path: "", eof_path: null },
                                            ],
                                          }
                                        : g,
                                    ),
                                  };
                                  updateSbasDraftLocal(
                                    {
                                      ...sbasDraftRef.current,
                                      epochs: nextEpochs,
                                    },
                                    { structural: true },
                                  );
                                }}
                                className="text-xs text-sp-accent hover:underline cursor-pointer"
                              >
                                {t("panels.insarWorkbench.sbasBurstAddBtn")}
                              </button>
                            )}
                          </div>
                          {sw.bursts.map((b, bIdx) => (
                            <div key={`${sw.subswath}-b-${bIdx}`} className="space-y-1">
                              {sw.bursts.length > 1 && (
                                <div className="flex items-center justify-between">
                                  <span className="font-mono text-xs text-sp-text-muted">
                                    {`${sw.subswath} #${bIdx + 1}`}
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() => {
                                      const nextEpochs = sbasDraftRef.current.epochs.slice();
                                      const cur = nextEpochs[idx];
                                      if (!cur) return;
                                      nextEpochs[idx] = {
                                        ...cur,
                                        subswaths: (cur.subswaths ?? []).map((g) =>
                                          g.subswath === sw.subswath
                                            ? {
                                                ...g,
                                                bursts: g.bursts.filter((_, i) => i !== bIdx),
                                              }
                                            : g,
                                        ),
                                      };
                                      sbasBrowseGenRef.current += 1;
                                      void persistSbas({ ...sbasDraftRef.current, epochs: nextEpochs });
                                    }}
                                    className="text-xs text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                                  >
                                    {t("panels.insarWorkbench.sbasBurstRemoveBtn")}
                                  </button>
                                </div>
                              )}
                              {(
                                [
                                  ["tiff_path", "TIFF", ["tiff", "tif"]],
                                  ["xml_path", "XML", ["xml"]],
                                  ["eof_path", "EOF", ["eof", "EOF"]],
                                ] as const
                              ).map(([field, lbl, exts]) => (
                                <div key={field} className="flex items-center gap-1">
                                  <span className="w-10 shrink-0 text-xs text-sp-text-muted">
                                    {lbl}
                                  </span>
                                  <EndVisiblePathInput
                                    data-testid={`insar-sbas-epoch-${idx}-sw-${sw.subswath}-burst-${bIdx}-${field}`}
                                    value={b[field] ?? ""}
                                    placeholder={lbl}
                                    onChange={(e) => {
                                      const nextEpochs = sbasDraftRef.current.epochs.slice();
                                      const cur = nextEpochs[idx];
                                      if (!cur) return;
                                      nextEpochs[idx] = {
                                        ...cur,
                                        subswaths: (cur.subswaths ?? []).map((g) =>
                                          g.subswath === sw.subswath
                                            ? {
                                                ...g,
                                                bursts: g.bursts.map((item, i) =>
                                                  i === bIdx
                                                    ? {
                                                        ...item,
                                                        [field]:
                                                          field === "eof_path"
                                                            ? e.target.value || null
                                                            : e.target.value,
                                                      }
                                                    : item,
                                                ),
                                              }
                                            : g,
                                        ),
                                      };
                                      updateSbasDraftLocal({
                                        ...sbasDraftRef.current,
                                        epochs: nextEpochs,
                                      });
                                    }}
                                    onBlur={(e) => {
                                      const nextEpochs = sbasDraftRef.current.epochs.slice();
                                      const cur = nextEpochs[idx];
                                      if (!cur) return;
                                      nextEpochs[idx] = {
                                        ...cur,
                                        subswaths: (cur.subswaths ?? []).map((g) =>
                                          g.subswath === sw.subswath
                                            ? {
                                                ...g,
                                                bursts: g.bursts.map((item, i) =>
                                                  i === bIdx
                                                    ? {
                                                        ...item,
                                                        [field]:
                                                          field === "eof_path"
                                                            ? e.target.value || null
                                                            : e.target.value,
                                                      }
                                                    : item,
                                                ),
                                              }
                                            : g,
                                        ),
                                      };
                                      void persistSbas({ ...sbasDraftRef.current, epochs: nextEpochs });
                                    }}
                                    className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs"
                                  />
                                  <button
                                    type="button"
                                    data-testid={`insar-sbas-epoch-${idx}-sw-${sw.subswath}-burst-${bIdx}-browse-${field}`}
                                    onClick={() =>
                                      void browseSbasSubswathFile(idx, sw.subswath, bIdx, field, [
                                        ...exts,
                                      ])
                                    }
                                    className="eo-settings-btn-secondary h-7 px-1.5 text-xs shrink-0"
                                  >
                                    {t("panels.insarWorkbench.burstBrowseFileBtn")}
                                  </button>
                                </div>
                              ))}
                            </div>
                          ))}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
                {!isCompleteEpoch(ep) && !isBlankEpoch(ep) && (
                  <p
                    data-testid={`insar-sbas-epoch-${idx}-incomplete-hint`}
                    className="text-xs text-sp-text-muted"
                  >
                    {t("panels.insarWorkbench.sbasEpochIncompleteHint")}
                  </p>
                )}
              </div>
              );
            })}
            <div className="space-y-1">
              <span className="block text-xs font-medium text-sp-text-secondary">
                {t("panels.insarWorkbench.sbasSharedDemLabel")}
              </span>
              <div className="flex items-center gap-1.5">
                <input
                  type="text"
                  data-testid="insar-sbas-dem-input"
                  value={sbasDraft.dem_path ?? ""}
                  onChange={(e) =>
                    updateSbasDraftLocal({
                      ...sbasDraftRef.current,
                      dem_path: e.target.value || null,
                    })
                  }
                  onBlur={(e) =>
                    persistSbas({
                      ...sbasDraftRef.current,
                      dem_path: e.target.value || null,
                    })
                  }
                  className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs"
                />
                <button
                  type="button"
                  data-testid="insar-sbas-dem-browse-btn"
                  onClick={() => {
                    if (!isTauriDesktopHost()) return;
                    const startProjectId = activeProjectIdRef.current;
                    const startGen = ++sbasBrowseGenRef.current;
                    const startRev = sbasDraftRevRef.current;
                    void pickLocalBurstFilePath(["tif", "tiff"]).then((picked) => {
                      if (
                        !picked ||
                        !mountedRef.current ||
                        activeProjectIdRef.current !== startProjectId ||
                        sbasBrowseGenRef.current !== startGen ||
                        sbasDraftRevRef.current !== startRev
                      ) {
                        return;
                      }
                      void persistSbas({ ...sbasDraftRef.current, dem_path: picked });
                    });
                  }}
                  className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0"
                >
                  {t("panels.insarWorkbench.burstBrowseFileBtn")}
                </button>
              </div>
            </div>
            <div className="flex items-center gap-2 pt-1">
              <button
                type="button"
                data-testid="insar-sbas-preflight-btn"
                disabled={!canRunSbas || localSbasPreflightBusy || localSbasRunning || mintpyRunning}
                onClick={() => void onPreflightLocalSbas?.(sbasDraftRef.current)}
                className="eo-settings-btn-secondary h-8 flex-1 text-xs disabled:opacity-50"
              >
                {t("panels.insarWorkbench.sbasPreflightBtn")}
              </button>
            </div>
            {localSbasPreflightResult && (
              <div
                data-testid="insar-sbas-preflight-summary"
                className="rounded-sp-sm bg-sp-success-bg px-2.5 py-2 text-xs text-sp-success-text tabular-nums"
              >
                {t("panels.insarWorkbench.sbasNetworkSummary", {
                  epochs: String(localSbasPreflightResult.plan.epochs.length),
                  pairs: String(localSbasPreflightResult.plan.pairs.length),
                  comps: String(localSbasPreflightResult.plan.connected_components),
                })}
              </div>
            )}
            {localSbasPreflightError && (
              <div
                data-testid="insar-sbas-preflight-error"
                className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text"
              >
                {localSbasPreflightError}
              </div>
            )}
          </div>
        );
      }
      if (node.node_id === "l1_baseline_plan" || node.node_id === "l2_local_ifg_stack") {
        return (
          <div data-testid="insar-sbas-run-actions" className="space-y-2 pb-2 border-b border-sp-divider">
            <div className="flex items-center gap-2">
              <button
                type="button"
                data-testid="insar-sbas-preflight-inline-btn"
                disabled={!canRunSbas || localSbasPreflightBusy || localSbasRunning || mintpyRunning}
                onClick={() => void onPreflightLocalSbas?.(sbasDraftRef.current)}
                className="eo-settings-btn-secondary h-8 px-3 text-xs disabled:opacity-50"
              >
                {t("panels.insarWorkbench.sbasPreflightBtn")}
              </button>
              <button
                type="button"
                data-testid="insar-sbas-run-btn"
                disabled={!canRunSbas || localSbasRunning || mintpyRunning}
                onClick={() => void onRunLocalSbas?.(sbasDraftRef.current)}
                className="eo-settings-btn-secondary h-8 flex-1 text-xs disabled:opacity-50"
              >
                {localSbasRunning
                  ? t("panels.insarWorkbench.sbasRunningLabel")
                  : t("panels.insarWorkbench.sbasRunStackBtn")}
              </button>
              {localSbasRunning && (
                <button
                  type="button"
                  data-testid="insar-sbas-cancel-btn"
                  onClick={() => void onCancelLocalSbas?.()}
                  className="eo-settings-btn-secondary h-8 px-2.5 text-xs"
                >
                  {t("panels.insarWorkbench.sbasCancelStackBtn")}
                </button>
              )}
            </div>
            {node.node_id === "l2_local_ifg_stack" && showNisarStreamingControls && (
              <NisarGslcStreamingControls
                streamingMode={Boolean(
                  effectiveParams.streaming_mode ?? NISAR_GSLC_STREAMING_DEFAULTS.streaming_mode,
                )}
                ramBudgetMb={
                  typeof effectiveParams.ram_budget_mb === "number"
                    ? effectiveParams.ram_budget_mb
                    : NISAR_GSLC_STREAMING_DEFAULTS.ram_budget_mb
                }
                tileSize={
                  typeof effectiveParams.tile_size === "number"
                    ? effectiveParams.tile_size
                    : NISAR_GSLC_STREAMING_DEFAULTS.tile_size
                }
                tileOverlap={
                  typeof effectiveParams.tile_overlap === "number"
                    ? effectiveParams.tile_overlap
                    : NISAR_GSLC_STREAMING_DEFAULTS.tile_overlap
                }
                unwrapperBackend={
                  (typeof effectiveParams.unwrapper_backend === "string"
                    ? effectiveParams.unwrapper_backend
                    : NISAR_GSLC_STREAMING_DEFAULTS.unwrapper_backend) as NisarGslcUnwrapperBackend
                }
                disabled={localSbasRunning || mintpyRunning}
                onChange={(patch) => {
                  for (const [k, v] of Object.entries(patch)) {
                    onUpdateParam(k, v);
                  }
                }}
              />
            )}
            {localSbasPreflightError && (
              <p className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text">
                {localSbasPreflightError}
              </p>
            )}
          </div>
        );
      }
    }

    if (node.node_id === "l1_scene_pairing" || node.node_id === "l1_pair_select") {
      return (
        <button
          type="button"
          data-testid="insar-node-open-step01-btn"
          onClick={() => onOpenClassicStep("01")}
          className="eo-settings-btn-secondary h-8 w-full justify-between px-3 text-xs"
        >
          <span>{t("panels.insarWorkbench.submitToHyp3Btn")}</span>
          <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
        </button>
      );
    }
    if (node.node_id === "l2_hyp3_cloud_jobs" || node.node_id === "l2_hyp3_single_pair") {
      return (
        <div className="space-y-2.5">
          <button
            type="button"
            data-testid="insar-node-open-step02-btn"
            onClick={() => onOpenClassicStep("02")}
            className="eo-settings-btn-secondary h-8 w-full justify-between px-3 text-xs"
          >
            <span>{t("panels.insarWorkbench.manageJobsBtn")}</span>
            <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
          {node.node_id === "l2_hyp3_single_pair" && onOpenLocalHyp3DinsarPair && (
            <div
              data-testid="insar-node-dinsar-import-card"
              className="rounded-sp-sm border border-sp-line bg-sp-card p-2.5 space-y-2"
            >
              <div className="text-xs font-medium text-sp-text">
                {t("panels.hyp3.openLocalHyp3PairBtn")}
              </div>
              <input
                type="text"
                data-testid="insar-node-dinsar-import-input"
                value={dinsarInspectorPath}
                onChange={(e) => setDinsarInspectorPath(e.target.value)}
                placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                className="eo-settings-input h-7 w-full px-2 font-mono text-xs"
              />
              <div className="flex flex-wrap items-center justify-between gap-1.5">
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    data-testid="insar-node-dinsar-browse-folder-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickDirectory(t("panels.hyp3.openLocalHyp3PairBtn"));
                      if (picked?.ok && picked.path) {
                        setDinsarInspectorPath(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-6 px-2 text-xs"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                  </button>
                  <button
                    type="button"
                    data-testid="insar-node-dinsar-browse-zip-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickOpenFile(
                        t("panels.hyp3.openLocalHyp3PairBtn"),
                        ["zip"],
                      );
                      if (picked?.ok && picked.path) {
                        setDinsarInspectorPath(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-6 px-2 text-xs"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseZip")}
                  </button>
                </div>
                <button
                  type="button"
                  data-testid="insar-node-dinsar-import-submit-btn"
                  disabled={openingLocalHyp3Pair || !dinsarInspectorPath.trim()}
                  onClick={() => void onOpenLocalHyp3DinsarPair(dinsarInspectorPath.trim())}
                  className="eo-settings-btn-primary h-6 px-2.5 text-xs disabled:opacity-45"
                >
                  {t("panels.hyp3.openLocalHyp3PairSubmit")}
                </button>
              </div>
            </div>
          )}
        </div>
      );
    }
    if (node.node_id === "l3_dinsar_map_qc") {
      return (
        <div className="space-y-2.5">
          {activeDinsarPair && onReopenActiveDinsarMap && (
            <button
              type="button"
              data-testid="insar-node-dinsar-reopen-map-btn"
              onClick={onReopenActiveDinsarMap}
              className="eo-settings-btn-primary h-8 w-full justify-center px-3 text-xs"
            >
              <span>{t("panels.hyp3.dinsarReopenOnMapBtn")}</span>
            </button>
          )}
          {onOpenLocalHyp3DinsarPair && (
            <div
              data-testid="insar-node-dinsar-import-card"
              className="rounded-sp-sm border border-sp-line bg-sp-card p-2.5 space-y-2"
            >
              <div className="text-xs font-medium text-sp-text">
                {t("panels.hyp3.openLocalHyp3PairBtn")}
              </div>
              <input
                type="text"
                data-testid="insar-node-dinsar-import-input"
                value={dinsarInspectorPath}
                onChange={(e) => setDinsarInspectorPath(e.target.value)}
                placeholder={t("panels.hyp3.openLocalHyp3PairPlaceholder")}
                className="eo-settings-input h-7 w-full px-2 font-mono text-xs"
              />
              <div className="flex flex-wrap items-center justify-between gap-1.5">
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    data-testid="insar-node-dinsar-browse-folder-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickDirectory(t("panels.hyp3.openLocalHyp3PairBtn"));
                      if (picked?.ok && picked.path) {
                        setDinsarInspectorPath(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-6 px-2 text-xs"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseFolder")}
                  </button>
                  <button
                    type="button"
                    data-testid="insar-node-dinsar-browse-zip-btn"
                    disabled={openingLocalHyp3Pair}
                    onClick={async () => {
                      if (!isTauriDesktopHost()) return;
                      const picked = await pickOpenFile(
                        t("panels.hyp3.openLocalHyp3PairBtn"),
                        ["zip"],
                      );
                      if (picked?.ok && picked.path) {
                        setDinsarInspectorPath(picked.path);
                        void onOpenLocalHyp3DinsarPair(picked.path);
                      }
                    }}
                    className="eo-settings-btn-secondary h-6 px-2 text-xs"
                  >
                    {t("panels.hyp3.openLocalHyp3PairBrowseZip")}
                  </button>
                </div>
                <button
                  type="button"
                  data-testid="insar-node-dinsar-import-submit-btn"
                  disabled={openingLocalHyp3Pair || !dinsarInspectorPath.trim()}
                  onClick={() => void onOpenLocalHyp3DinsarPair(dinsarInspectorPath.trim())}
                  className="eo-settings-btn-primary h-6 px-2.5 text-xs disabled:opacity-45"
                >
                  {t("panels.hyp3.openLocalHyp3PairSubmit")}
                </button>
              </div>
            </div>
          )}
          <button
            type="button"
            data-testid="insar-node-dinsar-open-step02-btn"
            onClick={() => onOpenClassicStep("02")}
            className="eo-settings-btn-secondary h-8 w-full justify-between px-3 text-xs"
          >
            <span>{t("panels.insarWorkbench.manageJobsBtn")}</span>
            <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
        </div>
      );
    }
    if (node.node_id === "l2_stack_prepare" || node.node_id === "l1_external_import") {
      const stackOpts = [
        { value: "", label: t("panels.insarWorkbench.projectLinkNone") },
        ...availableStacks.map((st) => ({
          value: st.stack_id,
          label: `${st.name} (${st.ready_product_count})`,
        })),
      ];
      return (
        <div className="space-y-3">
          {onBindStack && (
            <div className="space-y-1">
              <span className="block text-xs font-medium text-sp-text-secondary">
                {t("panels.insarWorkbench.bindStackLabel")}
              </span>
              <SpSelect
                data-testid="insar-node-bind-stack-select"
                value={linkedManifestId ?? ""}
                options={stackOpts}
                onChange={(v) => onBindStack(v || null)}
              />
            </div>
          )}
          {onBindWorkspace && (
            <div className="space-y-1">
              <span className="block text-xs font-medium text-sp-text-secondary">
                {t("panels.insarWorkbench.bindWorkspaceLabel")}
              </span>
              <div className="flex items-center gap-1.5">
                <input
                  type="text"
                  data-testid="insar-node-bind-ws-input"
                  value={workspaceDraft}
                  onChange={(e) => setWorkspaceDraft(e.target.value)}
                  placeholder={linkedWorkspaceDir || t("panels.insarWorkbench.projectLinkNone")}
                  className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs"
                />
                <button
                  type="button"
                  data-testid="insar-node-bind-ws-apply-btn"
                  onClick={() => onBindWorkspace(workspaceDraft.trim() || null)}
                  className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0"
                >
                  {t("panels.insarWorkbench.applyBindingBtn")}
                </button>
              </div>
            </div>
          )}
          {(onVerifyBoundStack || onPrepareBoundWorkspace) && linkedManifestId && (
            <div className="flex flex-wrap gap-2">
              {onVerifyBoundStack && (
                <button
                  type="button"
                  data-testid="insar-node-verify-stack-btn"
                  onClick={onVerifyBoundStack}
                  className="eo-settings-btn-secondary h-7 px-2.5 text-xs"
                >
                  {t("panels.insarWorkbench.verifyStackBtn")}
                </button>
              )}
              {onPrepareBoundWorkspace && (
                <button
                  type="button"
                  data-testid="insar-node-prepare-ws-btn"
                  onClick={onPrepareBoundWorkspace}
                  className="eo-settings-btn-primary h-7 px-2.5 text-xs"
                >
                  {t("panels.insarWorkbench.prepareWorkspaceBtn")}
                </button>
              )}
            </div>
          )}
          <div className={cn(onImportLocalDir ? "grid grid-cols-2 gap-2" : "block")}>
            {onImportLocalDir && (
              <button
                type="button"
                data-testid="insar-node-import-local-btn"
                onClick={onImportLocalDir}
                className="eo-settings-btn-secondary h-8 w-full justify-center px-2.5 text-xs whitespace-nowrap"
              >
                {t("panels.insarWorkbench.importLocalDirBtn")}
              </button>
            )}
            <button
              type="button"
              onClick={() => onOpenClassicStep("03")}
              className="eo-settings-btn-secondary h-8 w-full justify-between px-2.5 text-xs whitespace-nowrap"
            >
              <span className="truncate">{t("panels.insarWorkbench.openDetailStepBtn")}</span>
              <ArrowRight className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
            </button>
          </div>
        </div>
      );
    }
    return null;
  };

  return (
    <aside
      data-testid="insar-node-inspector"
      data-node-id={node.node_id}
      className="w-full min-[1080px]:w-[356px] shrink-0 h-full border-r border-sp-line bg-sp-surface flex flex-col min-h-0"
    >
      {/* Compact Node Header */}
      <div className="shrink-0 border-b border-sp-divider px-4 py-3 space-y-2">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="rounded-sp-sm bg-sp-card px-1.5 py-0.5 font-mono text-xs font-semibold text-sp-text-secondary shrink-0">
              {node.layer}
            </span>
            <h2 className="text-sm font-semibold text-sp-text truncate">
              {t(node.label_key as MessageKey)}
            </h2>
          </div>
          <span
            data-testid="insar-inspector-status-pill"
            className={cn(
              "inline-flex items-center rounded-sp-sm px-2 py-0.5 text-xs font-medium whitespace-nowrap shrink-0",
              qcToneClass(status, isStale),
            )}
          >
            {t(statusLabelKey(status, isStale, Boolean(qcReport?.metrics?.external_linked)))}
          </span>
        </div>

        {/* 3 Underline Tabs */}
        <div
          role="tablist"
          className="flex items-center gap-4 -mb-3 pt-1 text-xs"
        >
          <button
            type="button"
            role="tab"
            data-testid="insar-inspector-tab-params"
            aria-selected={activeTab === "params"}
            onClick={() => setActiveTab("params")}
            className={cn(
              "pb-2 border-b-2 font-medium whitespace-nowrap cursor-pointer transition-colors",
              activeTab === "params"
                ? "border-b-sp-accent-fill text-sp-text"
                : "border-b-transparent text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {nodeOverridesCount > 0
              ? t("panels.insarWorkbench.tabParamsOverrides", {
                  count: String(nodeOverridesCount),
                })
              : t("panels.insarWorkbench.tabParams")}
          </button>
          <button
            type="button"
            role="tab"
            data-testid="insar-inspector-tab-inputs"
            aria-selected={activeTab === "inputs"}
            onClick={() => setActiveTab("inputs")}
            className={cn(
              "pb-2 border-b-2 font-medium whitespace-nowrap cursor-pointer transition-colors",
              activeTab === "inputs"
                ? "border-b-sp-accent-fill text-sp-text"
                : "border-b-transparent text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {t("panels.insarWorkbench.tabInputs")}
          </button>
          <button
            type="button"
            role="tab"
            data-testid="insar-inspector-tab-qc"
            aria-selected={activeTab === "qc"}
            onClick={() => setActiveTab("qc")}
            className={cn(
              "pb-2 border-b-2 font-medium whitespace-nowrap cursor-pointer transition-colors",
              activeTab === "qc"
                ? "border-b-sp-accent-fill text-sp-text"
                : "border-b-transparent text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {t("panels.insarWorkbench.tabQc")}
          </button>
        </div>
      </div>

      {/* Scrollable Inspector Body */}
      <div className="flex-1 min-h-0 overflow-y-auto px-4 py-3 space-y-4">
        {activeTab === "params" && (
          <div data-testid="insar-inspector-params-panel" className="space-y-3">
            {renderNodeActionCta()}

            {nodeParamKeys.length > 0 ? (
              <div>{nodeParamKeys.map((k) => renderParamControl(k))}</div>
            ) : !isRemoteComputeMounted ? (
              <p className="text-xs text-sp-text-muted leading-relaxed">
                {t("panels.insarWorkbench.noEditableParamsHint")}
              </p>
            ) : null}

            {nodeOverridesCount > 0 && !isPlanned && (
              <button
                type="button"
                data-testid="insar-reset-sop-defaults-btn"
                onClick={onResetSopDefaults}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs"
              >
                <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.resetSopDefaults")}</span>
              </button>
            )}
          </div>
        )}

        {activeTab === "inputs" && (
          <div data-testid="insar-inspector-inputs-panel" className="space-y-3 text-xs">
            <div className="space-y-1">
              <div className="font-semibold text-sp-text-secondary">
                {t("panels.insarWorkbench.upstreamLabel")}
              </div>
              {node.upstream_node_ids.length === 0 ? (
                <p className="text-sp-text-muted">{t("panels.insarWorkbench.noUpstreamNodes")}</p>
              ) : (
                <div className="flex flex-wrap gap-1.5">
                  {node.upstream_node_ids.map((uid) => {
                    const upstreamNode = recipe?.nodes.find((n) => n.node_id === uid);
                    const upstreamLabel = upstreamNode
                      ? t(upstreamNode.label_key as MessageKey)
                      : uid;
                    return (
                      <span
                        key={uid}
                        data-testid={`insar-upstream-chip-${uid}`}
                        className="rounded-sp-sm bg-sp-card px-2 py-0.5 text-xs text-sp-text-secondary"
                      >
                        {upstreamLabel}
                      </span>
                    );
                  })}
                </div>
              )}
            </div>

            <dl className="divide-y divide-sp-divider/60 tabular-nums">
              <div className="flex items-center justify-between gap-2 py-1.5">
                <dt className="text-sp-text-muted">{t("panels.insarWorkbench.fingerprintLabel")}</dt>
                <dd className="font-mono text-sp-text">
                  {qcReport?.fingerprint ? qcReport.fingerprint.slice(0, 12) : "—"}
                </dd>
              </div>
              <div className="flex items-center justify-between gap-2 py-1.5">
                <dt className="text-sp-text-muted">{t("panels.insarWorkbench.durationLabel")}</dt>
                <dd className="font-mono text-sp-text">
                  {qcReport?.duration_ms ? formatPipelineDuration(qcReport.duration_ms) : "—"}
                </dd>
              </div>
            </dl>

            {isStale && (
              <div className="rounded-sp-sm bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text">
                {t("panels.insarPipeline.staleDueToOverride")}
              </div>
            )}

            <div className="space-y-1">
              <div className="font-semibold text-sp-text-secondary">
                {t("panels.insarWorkbench.evidenceLabel")}
              </div>
              {!qcReport || qcReport.evidence_paths.length === 0 ? (
                <p className="text-sp-text-muted">{t("panels.insarWorkbench.noEvidencePaths")}</p>
              ) : (
                <ul className="space-y-1">
                  {qcReport.evidence_paths.map((ep) => (
                    <li
                      key={ep}
                      className="flex items-center justify-between gap-2 rounded-sp-sm bg-sp-card px-2 py-1"
                    >
                      <span className="font-mono text-xs text-sp-text-secondary truncate" title={ep}>
                        {formatSanitizedDirDisplay(ep)}
                      </span>
                      {onOpenEvidenceDir && (
                        <button
                          type="button"
                          onClick={() => onOpenEvidenceDir(ep)}
                          aria-label={t("panels.insarWorkbench.openFolder")}
                          className="h-6 w-6 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0"
                        >
                          <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>
        )}

        {activeTab === "qc" && (
          <div data-testid="insar-inspector-qc-panel" className="space-y-3 pb-4 text-xs">
            {(node.node_id === "l2_local_coreg_ifg" ||
              node.node_id === "l2_local_ifg_stack" ||
              node.node_id === "post_process") &&
              (onLocalQcDiagnose || onLocalL2Orchestrate) && (
                <div
                  data-testid="insar-inspector-local-assistant-triggers"
                  className="flex flex-wrap items-center gap-1.5"
                >
                  {onLocalQcDiagnose && (
                    <InsarAssistantTrigger
                      scenario="local_qc_diagnose"
                      onTrigger={onLocalQcDiagnose}
                      size="xs"
                    />
                  )}
                  {onLocalL2Orchestrate && (
                    <InsarAssistantTrigger
                      scenario="local_l2_orchestrate"
                      onTrigger={onLocalL2Orchestrate}
                      size="xs"
                    />
                  )}
                </div>
              )}

            {/* Compact 1-line verdict badge; full InsarModeQualityCard lives in the right viewport to avoid duplication */}
            {node.node_id === "post_process" && modeQuality && (
              <div
                data-testid="insar-inspector-qc-verdict-badge"
                data-status={modeQuality.status}
                className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-canvas px-2.5 py-2"
              >
                <span className="text-sp-text-secondary shrink-0">
                  {t("panels.insarCompare.metricQualityStatus")}
                </span>
                <div className="flex items-center gap-2 min-w-0">
                  <span
                    className={cn(
                      "rounded-sp-sm px-2 py-0.5 font-mono text-xs font-semibold shrink-0",
                      modeQuality.status === "PASS"
                        ? "bg-sp-success-bg text-sp-success-text"
                        : modeQuality.status === "FAIL"
                          ? "bg-sp-danger-bg text-sp-danger-text"
                          : "bg-sp-warning-bg text-sp-warning-text",
                    )}
                  >
                    {modeQuality.status}
                  </span>
                </div>
              </div>
            )}

            {qcReport?.blocking_error && (
              <div
                role="alert"
                className="flex items-start gap-2 rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
              >
                <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" strokeWidth={1.75} />
                <div className="space-y-1 min-w-0">
                  <div className="font-semibold">{t("panels.insarWorkbench.qcBlockingTitle")}</div>
                  <p className="break-words">{qcReport.blocking_error}</p>
                </div>
              </div>
            )}

            {(() => {
              const rawMqc = qcReport?.metrics?.subswath_merge_qc;
              if (
                !rawMqc ||
                typeof rawMqc !== "object" ||
                !Array.isArray((rawMqc as { subswaths?: unknown[] }).subswaths)
              ) {
                return null;
              }
              const mqc = rawMqc as {
                anchor_subswath?: string;
                subswaths?: string[];
                total_burst_count?: number;
                blend_mode?: { kind?: string; half_width_px?: number };
                seams?: Array<{
                  post_align_residual_rad?: number;
                  overlap_pixels_high_coh?: number;
                }>;
              };
              const maxRes = (mqc.seams ?? []).reduce(
                (acc, s) => Math.max(acc, Math.abs(s.post_align_residual_rad ?? 0)),
                0,
              );
              const minOvl =
                (mqc.seams ?? []).length > 0
                  ? Math.min(
                      ...(mqc.seams ?? []).map((s) => s.overlap_pixels_high_coh ?? 0),
                    )
                  : 0;
              const blendLabel =
                mqc.blend_mode?.kind === "midline_hard_cut"
                  ? t("panels.insarWorkbench.subswathBlendHardCut")
                  : t("panels.insarWorkbench.subswathBlendFeather", {
                      px: String(mqc.blend_mode?.half_width_px ?? 6),
                    });
              return (
                <div
                  data-testid="insar-qc-subswath-summary"
                  className="rounded-sp-sm border border-sp-line bg-sp-canvas px-2.5 py-2 space-y-1 text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-semibold text-sp-text-secondary">
                      {t("panels.insarWorkbench.qcMetricSubswathMerge")}
                    </span>
                    <span className="font-mono text-sp-accent">
                      {(mqc.subswaths ?? []).join("+")}
                    </span>
                  </div>
                  <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                    <span>{t("panels.insarWorkbench.subswathSummaryAnchorBurst")}</span>
                    <span className="font-mono text-sp-text">
                      {mqc.anchor_subswath ?? "IW2"}
                      {mqc.total_burst_count ? ` · ${mqc.total_burst_count}` : ""}
                    </span>
                  </div>
                  <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                    <span>{t("panels.insarWorkbench.subswathSummaryResidualOverlap")}</span>
                    <span className="font-mono text-sp-text">
                      {`${maxRes.toFixed(3)} rad · ${minOvl.toLocaleString("en-US")} px`}
                    </span>
                  </div>
                  <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                    <span>{t("panels.insarWorkbench.subswathSummaryBlendMode")}</span>
                    <span className="font-mono text-sp-text">{blendLabel}</span>
                  </div>
                  {(() => {
                    const mqcRec = mqc as {
                      esd_eligible?: boolean;
                      esd_enabled?: boolean;
                      esd_metadata_present?: boolean;
                      esd_qc?: {
                        esd_applied?: boolean;
                        esd_azimuth_offset_px?: number;
                        esd_coherence?: number;
                      };
                    };
                    const esdElig = Boolean(mqcRec.esd_eligible);
                    const esdEnabled = mqcRec.esd_enabled !== false;
                    const esdApplied = Boolean(
                      mqcRec.esd_qc?.esd_applied ?? qcReport?.metrics?.esd_applied,
                    );
                    const esdOff =
                      typeof (mqcRec.esd_qc?.esd_azimuth_offset_px ??
                        qcReport?.metrics?.esd_azimuth_offset_px) === "number"
                        ? (mqcRec.esd_qc?.esd_azimuth_offset_px ??
                            (qcReport?.metrics?.esd_azimuth_offset_px as number))
                        : null;
                    const esdCoh =
                      typeof (mqcRec.esd_qc?.esd_coherence ??
                        qcReport?.metrics?.esd_coherence) === "number"
                        ? (mqcRec.esd_qc?.esd_coherence ??
                            (qcReport?.metrics?.esd_coherence as number))
                        : null;
                    // Codex R2-m1: check explicit esd_metadata_present === false BEFORE esdElig
                    // so legacy typed D-InSAR reports without ESD metadata always show legacy-unknown.
                    const esdHasMeta =
                      mqcRec.esd_metadata_present === true ||
                      (mqcRec.esd_metadata_present !== false &&
                        (mqcRec.esd_qc != null || qcReport?.metrics?.esd_applied !== undefined));
                    return (
                      <div
                        data-testid="insar-qc-subswath-esd-status"
                        className="flex items-center justify-between gap-2 text-sp-text-muted"
                      >
                        <span>{t("panels.insarWorkbench.esdRowLabel")}</span>
                        <span className="font-mono text-sp-text text-right">
                          {!esdHasMeta
                            ? t("panels.insarWorkbench.esdLegacyUnknown")
                            : !esdElig
                              ? t("panels.insarWorkbench.esdNotTriggered")
                              : !esdEnabled
                                ? t("panels.insarWorkbench.esdDisabledManual")
                                : esdApplied && esdOff !== null && esdCoh !== null
                                  ? t("panels.insarWorkbench.esdAppliedSingle", {
                                      offset: `${esdOff >= 0 ? "+" : ""}${esdOff.toFixed(4)}`,
                                      coh: esdCoh.toFixed(2),
                                    })
                                  : t("panels.insarWorkbench.esdSkippedLowConf")}
                        </span>
                      </div>
                    );
                  })()}
                </div>
              );
            })()}

            {Array.isArray(qcReport?.metrics?.subswaths) &&
              qcReport.metrics.subswaths.length >= 2 &&
              (() => {
                const swList = qcReport.metrics.subswaths as string[];
                const maxRes =
                  typeof qcReport.metrics.max_seam_residual_rad === "number"
                    ? `${qcReport.metrics.max_seam_residual_rad.toFixed(3)} rad`
                    : "—";
                const lowOvl =
                  typeof qcReport.metrics.low_overlap_warning_pairs === "number"
                    ? qcReport.metrics.low_overlap_warning_pairs.toLocaleString("en-US")
                    : "0";
                const maxRmse =
                  typeof qcReport.metrics.max_post_merge_rewrap_rmse_rad === "number"
                    ? `${qcReport.metrics.max_post_merge_rewrap_rmse_rad.toFixed(3)} rad`
                    : "—";
                return (
                  <div
                    data-testid="insar-qc-sbas-subswath-summary"
                    className="rounded-sp-sm border border-sp-line bg-sp-canvas px-2.5 py-2 space-y-1 text-xs"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-semibold text-sp-text-secondary">
                        {t("panels.insarWorkbench.sbasSubswathSummaryTitle")}
                      </span>
                      <span className="font-mono text-sp-accent">{swList.join("+")}</span>
                    </div>
                    <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                      <span>{t("panels.insarWorkbench.sbasSummaryMaxResidual")}</span>
                      <span className="font-mono text-sp-text">{maxRes}</span>
                    </div>
                    <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                      <span>{t("panels.insarWorkbench.sbasSummaryLowOverlapPairs")}</span>
                      <span className="font-mono text-sp-text">{lowOvl}</span>
                    </div>
                    <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                      <span>{t("panels.insarWorkbench.sbasSummaryMaxPostMergeRmse")}</span>
                      <span className="font-mono text-sp-text">{maxRmse}</span>
                    </div>
                    {(() => {
                      const esdElig = Boolean(qcReport.metrics.esd_eligible);
                      const esdEnabled = qcReport.metrics.esd_enabled !== false;
                      const esdMetaPresent =
                        qcReport.metrics.esd_metadata_present === undefined
                          ? typeof qcReport.metrics.esd_eligible === "boolean"
                          : Boolean(qcReport.metrics.esd_metadata_present);
                      const esdApplied =
                        typeof qcReport.metrics.esd_applied_pairs === "number"
                          ? qcReport.metrics.esd_applied_pairs
                          : 0;
                      const totalPairs =
                        typeof qcReport.metrics.pair_count === "number"
                          ? qcReport.metrics.pair_count
                          : 0;
                      const esdOff =
                        typeof qcReport.metrics.esd_median_offset_px === "number"
                          ? qcReport.metrics.esd_median_offset_px
                          : null;
                      const esdCoh =
                        typeof qcReport.metrics.esd_median_coherence === "number"
                          ? qcReport.metrics.esd_median_coherence
                          : null;
                      return (
                        <div
                          data-testid="insar-qc-sbas-esd-status"
                          className="flex items-start justify-between gap-2 text-sp-text-muted"
                        >
                          <span className="shrink-0 whitespace-nowrap">
                            {t("panels.insarWorkbench.esdRowLabel")}
                          </span>
                          {!esdMetaPresent && esdApplied === 0 ? (
                            <span className="font-mono text-sp-text text-right leading-snug">
                              {t("panels.insarWorkbench.esdLegacyUnknown")}
                            </span>
                          ) : !esdElig ? (
                            <span className="font-mono text-sp-text text-right leading-snug">
                              {t("panels.insarWorkbench.esdNotTriggered")}
                            </span>
                          ) : !esdEnabled ? (
                            <span className="font-mono text-sp-text text-right leading-snug">
                              {t("panels.insarWorkbench.esdDisabledManual")}
                            </span>
                          ) : esdApplied > 0 ? (
                            <span className="flex flex-col items-end gap-0.5 font-mono text-sp-text text-right leading-snug">
                              <span className="whitespace-nowrap">
                                {t("panels.insarWorkbench.esdAppliedStackHead", {
                                  applied: String(esdApplied),
                                  total: String(totalPairs),
                                })}
                              </span>
                              <span className="text-xs text-sp-text-muted whitespace-nowrap">
                                {t("panels.insarWorkbench.esdAppliedStackMeta", {
                                  offset:
                                    esdOff !== null
                                      ? `${esdOff >= 0 ? "+" : ""}${esdOff.toFixed(4)}`
                                      : "—",
                                  coh: esdCoh !== null ? esdCoh.toFixed(2) : "—",
                                })}
                              </span>
                            </span>
                          ) : (
                            <span className="font-mono text-sp-text text-right leading-snug">
                              {t("panels.insarWorkbench.esdSkippedLowConf")}
                            </span>
                          )}
                        </div>
                      );
                    })()}
                  </div>
                );
              })()}

            {qcReport && qcReport.info_notes && qcReport.info_notes.length > 0 && (
              <details
                data-testid="insar-inspector-qc-info-notes"
                className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-1.5 text-xs text-sp-text-secondary"
              >
                <summary className="cursor-pointer select-none font-medium text-sp-text-secondary hover:text-sp-text">
                  {(() => {
                    const pairCount =
                      typeof qcReport.metrics.pair_count === "number"
                        ? qcReport.metrics.pair_count
                        : 0;
                    const flagged =
                      typeof qcReport.metrics.low_overlap_warning_pairs === "number" &&
                      qcReport.metrics.low_overlap_warning_pairs > 0
                        ? qcReport.metrics.low_overlap_warning_pairs
                        : qcReport.info_notes!.length;
                    if (qcReport.node_id === "l2_local_ifg_stack" && pairCount > 0) {
                      return t("panels.insarWorkbench.qcInfoNotesSeamSummary", {
                        flagged: String(flagged),
                        total: String(pairCount),
                      });
                    }
                    return t("panels.insarWorkbench.qcInfoNotesCount", {
                      count: String(qcReport.info_notes!.length),
                    });
                  })()}
                </summary>
                <ul className="mt-1.5 space-y-1 border-t border-sp-divider pt-1.5 text-sp-text-muted leading-relaxed">
                  {qcReport.info_notes.map((note, i) => (
                    <li key={i}>{formatQcWarningPill(note, qcReport.metrics.dem_coverage_ratio, t)}</li>
                  ))}
                </ul>
              </details>
            )}

            {qcReport && qcReport.warnings.length > 0 && (
              <div className="space-y-1.5" data-testid="insar-inspector-qc-warnings">
                <div className="font-semibold text-sp-text-secondary">
                  {t("panels.insarWorkbench.qcWarningsTitle")}
                </div>
                <div className="flex flex-wrap gap-1.5">
                {qcReport.warnings.map((w, i) => {
                  const localized = formatQcWarningPill(
                    w,
                    qcReport.metrics.dem_coverage_ratio,
                    t,
                  );
                  return (
                    <span
                      key={i}
                      title={localized}
                      className="inline-flex items-center rounded-sp-sm bg-sp-warning-bg px-2 py-0.5 text-xs font-medium text-sp-warning-text"
                    >
                      {localized}
                    </span>
                  );
                })}
                </div>
              </div>
            )}

            {(() => {
              const hasSubswathSummaryCard = Boolean(
                qcReport?.metrics?.subswath_merge_qc &&
                  typeof qcReport.metrics.subswath_merge_qc === "object" &&
                  Array.isArray(
                    (qcReport.metrics.subswath_merge_qc as { subswaths?: unknown[] }).subswaths,
                  ),
              );
              const hasSbasSubswathSummaryCard = Boolean(
                Array.isArray(qcReport?.metrics?.subswaths) &&
                  qcReport.metrics.subswaths.length >= 2,
              );
              const sbasDuplicateKeys = new Set([
                "subswaths",
                "max_seam_residual_rad",
                "low_overlap_warning_pairs",
                "max_post_merge_rewrap_rmse_rad",
                "esd_eligible",
                "esd_enabled",
                "esd_metadata_present",
                "esd_applied_pairs",
                "esd_median_offset_px",
                "esd_median_coherence",
              ]);
              const visibleMetricEntries = qcReport
                ? Object.entries(qcReport.metrics)
                    .filter(
                      ([k, v]) =>
                        !k.endsWith("_data_url") &&
                        k !== "external_linked" &&
                        !(hasSubswathSummaryCard && k === "subswath_merge_qc") &&
                        !(hasSbasSubswathSummaryCard && sbasDuplicateKeys.has(k)) &&
                        !(v !== null && typeof v === "object" && !Array.isArray(v)),
                    )
                    .sort(([a], [b]) => getMetricOrderIndex(a) - getMetricOrderIndex(b))
                : [];
              if (visibleMetricEntries.length === 0) {
                return (
                  <p className="text-sp-text-muted">{t("panels.insarWorkbench.noQcMetricsYet")}</p>
                );
              }
              const visibleMetricsRecord = Object.fromEntries(visibleMetricEntries);
              return (
                <div className="space-y-3">
                  <dl className="divide-y divide-sp-divider/60 tabular-nums">
                    {visibleMetricEntries.map(([k, v]) => {
                      const labelKey = QC_METRIC_LABEL_KEYS[k];
                      const label = labelKey ? t(labelKey) : k;
                      const rawString = v === null || v === undefined ? "—" : String(v);
                      const formatted = formatQcMetricValue(k, v, t);
                      const isVerdictId = k === "verdict_id" && v !== null && v !== undefined;
                      return (
                        <div
                          key={k}
                          data-testid={`insar-qc-metric-${k}`}
                          className="flex items-center justify-between gap-3 py-1.5 min-w-0"
                        >
                          <dt className="text-sp-text-muted shrink-0 whitespace-nowrap">
                            {label}
                          </dt>
                          <div className="flex items-center gap-1.5 min-w-0 flex-1 justify-end">
                            <dd
                              title={rawString}
                              className="font-mono text-sp-text text-right min-w-0 truncate"
                            >
                              {formatted}
                            </dd>
                            {isVerdictId && (
                              <button
                                type="button"
                                data-testid="insar-copy-verdict-id-btn"
                                onClick={() => handleCopyVerdictId(rawString)}
                                aria-label={
                                  copiedVerdictId
                                    ? t("panels.insarWorkbench.copiedVerdictId")
                                    : t("panels.insarWorkbench.copyVerdictId")
                                }
                                title={
                                  copiedVerdictId
                                    ? t("panels.insarWorkbench.copiedVerdictId")
                                    : t("panels.insarWorkbench.copyVerdictId")
                                }
                                className="h-6 w-6 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0"
                              >
                                {copiedVerdictId ? (
                                  <Check className="h-3.5 w-3.5 text-sp-success-text" strokeWidth={2} />
                                ) : (
                                  <Copy className="h-3.5 w-3.5" strokeWidth={1.75} />
                                )}
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </dl>

                  <details className="border-t border-sp-divider/60 pt-2">
                    <summary className="cursor-pointer select-none text-xs text-sp-text-muted hover:text-sp-text-secondary">
                      {t("panels.insarWorkbench.rawMetricKeysToggle")}
                    </summary>
                    <pre className="mt-2 max-h-40 overflow-auto rounded-sp-sm bg-sp-card p-2 font-mono text-xs text-sp-text-secondary whitespace-pre-wrap break-all">
                      {JSON.stringify(visibleMetricsRecord, null, 2)}
                    </pre>
                  </details>
                </div>
              );
            })()}
          </div>
        )}
      </div>
    </aside>
  );
}
