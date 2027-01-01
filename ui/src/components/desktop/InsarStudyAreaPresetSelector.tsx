import { useEffect, useState } from "react";
import {
  AlertTriangle,
  BookOpen,
  ExternalLink,
  Info,
  RotateCcw,
  ShieldAlert,
  Waves,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { Checkbox } from "@/components/ui/checkbox";
import { SpSelect } from "@/components/ui/SpSelect";
import { InsarPresetDiffPreview } from "./InsarPresetDiffPreview";
import {
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  computePresetParameterDiff,
  evaluateInsarPresetRedlines,
  evaluatePresetDrift,
  getAllPresetCitations,
  getBandAdaptation,
  type InsarEmpiricalPresetSpec,
  type InsarPresetCurrentConfig,
  type InsarPresetRedlineCode,
  type InsarRadarBand,
  type InsarStudyAreaPresetId,
} from "@/lib/insarEmpiricalPresets";

const REDLINE_KEY_MAP: Record<InsarPresetRedlineCode, MessageKey> = {
  coseismic_deramp: "insarPresets.redlines.coseismic_deramp",
  volcano_deramp: "insarPresets.redlines.volcano_deramp",
  permafrost_deramp: "insarPresets.redlines.permafrost_deramp",
  tropo_height_correlation_bias: "insarPresets.redlines.tropo_height_correlation_bias",
  l_band_ionosphere_off: "insarPresets.redlines.l_band_ionosphere_off",
  nisar_zero_redundancy_coh: "insarPresets.redlines.nisar_zero_redundancy_coh",
  coseismic_missing_step_date: "insarPresets.redlines.coseismic_missing_step_date",
  invalid_step_func_date: "insarPresets.redlines.invalid_step_func_date",
  mining_phase_closure_low_redundancy:
    "insarPresets.redlines.mining_phase_closure_low_redundancy",
};

const PRESET_LABEL_KEYS: Record<InsarStudyAreaPresetId, MessageKey> = {
  urban_subsidence: "insarPresets.scenarios.urban_subsidence.label",
  alpine_vegetated_landslide: "insarPresets.scenarios.alpine_vegetated_landslide.label",
  mining_large_gradient_collapse: "insarPresets.scenarios.mining_large_gradient_collapse.label",
  volcanic_deformation: "insarPresets.scenarios.volcanic_deformation.label",
  permafrost_seasonal_freeze_thaw:
    "insarPresets.scenarios.permafrost_seasonal_freeze_thaw.label",
  earthquake_co_postseismic: "insarPresets.scenarios.earthquake_co_postseismic.label",
};

const PRESET_RATIONALE_KEYS: Record<InsarStudyAreaPresetId, MessageKey> = {
  urban_subsidence: "insarPresets.scenarios.urban_subsidence.rationale",
  alpine_vegetated_landslide: "insarPresets.scenarios.alpine_vegetated_landslide.rationale",
  mining_large_gradient_collapse:
    "insarPresets.scenarios.mining_large_gradient_collapse.rationale",
  volcanic_deformation: "insarPresets.scenarios.volcanic_deformation.rationale",
  permafrost_seasonal_freeze_thaw:
    "insarPresets.scenarios.permafrost_seasonal_freeze_thaw.rationale",
  earthquake_co_postseismic: "insarPresets.scenarios.earthquake_co_postseismic.rationale",
};

const BOUNDARY_KEYS: Record<string, MessageKey> = {
  VB_URBAN_GRADIENT_LIMIT: "insarPresets.validity.boundaries.VB_URBAN_GRADIENT_LIMIT",
  VB_URBAN_NO_HEIGHT_CORRELATION: "insarPresets.validity.boundaries.VB_URBAN_NO_HEIGHT_CORRELATION",
  VB_URBAN_LBAND_IONO: "insarPresets.validity.boundaries.VB_URBAN_LBAND_IONO",
  VB_ALPINE_SHADOW_MASK: "insarPresets.validity.boundaries.VB_ALPINE_SHADOW_MASK",
  VB_ALPINE_STRATIFIED_TROPO: "insarPresets.validity.boundaries.VB_ALPINE_STRATIFIED_TROPO",
  VB_ALPINE_NO_HEIGHT_CORRELATION: "insarPresets.validity.boundaries.VB_ALPINE_NO_HEIGHT_CORRELATION",
  VB_ALPINE_CONNCOMP_AREA: "insarPresets.validity.boundaries.VB_ALPINE_CONNCOMP_AREA",
  VB_MINING_FRINGE_ALIASING: "insarPresets.validity.boundaries.VB_MINING_FRINGE_ALIASING",
  VB_MINING_TEMP_BASELINE: "insarPresets.validity.boundaries.VB_MINING_TEMP_BASELINE",
  VB_MINING_LOW_REDUNDANCY_CLOSURE:
    "insarPresets.validity.boundaries.VB_MINING_LOW_REDUNDANCY_CLOSURE",
  VB_VOLCANO_NO_HEIGHT_CORRELATION:
    "insarPresets.validity.boundaries.VB_VOLCANO_NO_HEIGHT_CORRELATION",
  VB_VOLCANO_STRATIFIED_TROPO: "insarPresets.validity.boundaries.VB_VOLCANO_STRATIFIED_TROPO",
  VB_VOLCANO_SHADOW_MASK: "insarPresets.validity.boundaries.VB_VOLCANO_SHADOW_MASK",
  VB_PERMAFROST_NO_DERAMP: "insarPresets.validity.boundaries.VB_PERMAFROST_NO_DERAMP",
  VB_PERMAFROST_MIN_TIME_SPAN: "insarPresets.validity.boundaries.VB_PERMAFROST_MIN_TIME_SPAN",
  VB_PERMAFROST_WINTER_BRIDGE: "insarPresets.validity.boundaries.VB_PERMAFROST_WINTER_BRIDGE",
  VB_QUAKE_NO_DERAMP: "insarPresets.validity.boundaries.VB_QUAKE_NO_DERAMP",
  VB_QUAKE_STEP_FUNC_DATE: "insarPresets.validity.boundaries.VB_QUAKE_STEP_FUNC_DATE",
  VB_QUAKE_NEAR_FIELD_ALIASING: "insarPresets.validity.boundaries.VB_QUAKE_NEAR_FIELD_ALIASING",
};

const BOUNDARY_METRIC_KEYS: Record<string, MessageKey> = {
  max_phase_gradient_cm_per_px: "insarPresets.validity.metrics.max_phase_gradient_cm_per_px",
  tropo_method: "insarPresets.validity.metrics.tropo_method",
  ionospheric_delay_method: "insarPresets.validity.metrics.ionospheric_delay_method",
  shadow_mask: "insarPresets.validity.metrics.shadow_mask",
  unwrap_conn_comp_min_area: "insarPresets.validity.metrics.unwrap_conn_comp_min_area",
  network_temp_base_max_days: "insarPresets.validity.metrics.network_temp_base_max_days",
  unwrap_error_method: "insarPresets.validity.metrics.unwrap_error_method",
  deramp: "insarPresets.validity.metrics.deramp",
  stack_span_years: "insarPresets.validity.metrics.stack_span_years",
  topographic_residual_step_func_date:
    "insarPresets.validity.metrics.topographic_residual_step_func_date",
};

const BOUNDARY_LIMIT_KEYS: Record<string, { c: MessageKey; l: MessageKey }> = {
  VB_URBAN_GRADIENT_LIMIT: {
    c: "insarPresets.validity.limits.VB_URBAN_GRADIENT_LIMIT.c",
    l: "insarPresets.validity.limits.VB_URBAN_GRADIENT_LIMIT.l",
  },
  VB_URBAN_NO_HEIGHT_CORRELATION: {
    c: "insarPresets.validity.limits.VB_URBAN_NO_HEIGHT_CORRELATION.c",
    l: "insarPresets.validity.limits.VB_URBAN_NO_HEIGHT_CORRELATION.l",
  },
  VB_URBAN_LBAND_IONO: {
    c: "insarPresets.validity.limits.VB_URBAN_LBAND_IONO.c",
    l: "insarPresets.validity.limits.VB_URBAN_LBAND_IONO.l",
  },
  VB_ALPINE_SHADOW_MASK: {
    c: "insarPresets.validity.limits.VB_ALPINE_SHADOW_MASK.c",
    l: "insarPresets.validity.limits.VB_ALPINE_SHADOW_MASK.l",
  },
  VB_ALPINE_STRATIFIED_TROPO: {
    c: "insarPresets.validity.limits.VB_ALPINE_STRATIFIED_TROPO.c",
    l: "insarPresets.validity.limits.VB_ALPINE_STRATIFIED_TROPO.l",
  },
  VB_ALPINE_NO_HEIGHT_CORRELATION: {
    c: "insarPresets.validity.limits.VB_ALPINE_NO_HEIGHT_CORRELATION.c",
    l: "insarPresets.validity.limits.VB_ALPINE_NO_HEIGHT_CORRELATION.l",
  },
  VB_ALPINE_CONNCOMP_AREA: {
    c: "insarPresets.validity.limits.VB_ALPINE_CONNCOMP_AREA.c",
    l: "insarPresets.validity.limits.VB_ALPINE_CONNCOMP_AREA.l",
  },
  VB_MINING_FRINGE_ALIASING: {
    c: "insarPresets.validity.limits.VB_MINING_FRINGE_ALIASING.c",
    l: "insarPresets.validity.limits.VB_MINING_FRINGE_ALIASING.l",
  },
  VB_MINING_TEMP_BASELINE: {
    c: "insarPresets.validity.limits.VB_MINING_TEMP_BASELINE.c",
    l: "insarPresets.validity.limits.VB_MINING_TEMP_BASELINE.l",
  },
  VB_MINING_LOW_REDUNDANCY_CLOSURE: {
    c: "insarPresets.validity.limits.VB_MINING_LOW_REDUNDANCY_CLOSURE.c",
    l: "insarPresets.validity.limits.VB_MINING_LOW_REDUNDANCY_CLOSURE.l",
  },
  VB_VOLCANO_NO_HEIGHT_CORRELATION: {
    c: "insarPresets.validity.limits.VB_VOLCANO_NO_HEIGHT_CORRELATION.c",
    l: "insarPresets.validity.limits.VB_VOLCANO_NO_HEIGHT_CORRELATION.l",
  },
  VB_VOLCANO_STRATIFIED_TROPO: {
    c: "insarPresets.validity.limits.VB_VOLCANO_STRATIFIED_TROPO.c",
    l: "insarPresets.validity.limits.VB_VOLCANO_STRATIFIED_TROPO.l",
  },
  VB_VOLCANO_SHADOW_MASK: {
    c: "insarPresets.validity.limits.VB_VOLCANO_SHADOW_MASK.c",
    l: "insarPresets.validity.limits.VB_VOLCANO_SHADOW_MASK.l",
  },
  VB_PERMAFROST_NO_DERAMP: {
    c: "insarPresets.validity.limits.VB_PERMAFROST_NO_DERAMP.c",
    l: "insarPresets.validity.limits.VB_PERMAFROST_NO_DERAMP.l",
  },
  VB_PERMAFROST_MIN_TIME_SPAN: {
    c: "insarPresets.validity.limits.VB_PERMAFROST_MIN_TIME_SPAN.c",
    l: "insarPresets.validity.limits.VB_PERMAFROST_MIN_TIME_SPAN.l",
  },
  VB_PERMAFROST_WINTER_BRIDGE: {
    c: "insarPresets.validity.limits.VB_PERMAFROST_WINTER_BRIDGE.c",
    l: "insarPresets.validity.limits.VB_PERMAFROST_WINTER_BRIDGE.l",
  },
  VB_QUAKE_NO_DERAMP: {
    c: "insarPresets.validity.limits.VB_QUAKE_NO_DERAMP.c",
    l: "insarPresets.validity.limits.VB_QUAKE_NO_DERAMP.l",
  },
  VB_QUAKE_STEP_FUNC_DATE: {
    c: "insarPresets.validity.limits.VB_QUAKE_STEP_FUNC_DATE.c",
    l: "insarPresets.validity.limits.VB_QUAKE_STEP_FUNC_DATE.l",
  },
  VB_QUAKE_NEAR_FIELD_ALIASING: {
    c: "insarPresets.validity.limits.VB_QUAKE_NEAR_FIELD_ALIASING.c",
    l: "insarPresets.validity.limits.VB_QUAKE_NEAR_FIELD_ALIASING.l",
  },
};

const WARNING_KEYS: Record<string, { message: MessageKey; mitigation: MessageKey }> = {
  INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN: {
    message: "insarPresets.validity.warnings.INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN.mitigation",
  },
  INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED: {
    message: "insarPresets.validity.warnings.INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED.mitigation",
  },
  INSAR_WARN_SHADOW_MASK_DISABLED: {
    message: "insarPresets.validity.warnings.INSAR_WARN_SHADOW_MASK_DISABLED.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_SHADOW_MASK_DISABLED.mitigation",
  },
  INSAR_WARN_STRATIFIED_TROPO_MISSING: {
    message: "insarPresets.validity.warnings.INSAR_WARN_STRATIFIED_TROPO_MISSING.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_STRATIFIED_TROPO_MISSING.mitigation",
  },
  INSAR_WARN_CONNCOMP_MIN_AREA_TOO_LARGE: {
    message: "insarPresets.validity.warnings.INSAR_WARN_CONNCOMP_MIN_AREA_TOO_LARGE.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_CONNCOMP_MIN_AREA_TOO_LARGE.mitigation",
  },
  INSAR_WARN_MINING_TEMPORAL_BASELINE_TOO_LONG: {
    message:
      "insarPresets.validity.warnings.INSAR_WARN_MINING_TEMPORAL_BASELINE_TOO_LONG.message",
    mitigation:
      "insarPresets.validity.warnings.INSAR_WARN_MINING_TEMPORAL_BASELINE_TOO_LONG.mitigation",
  },
  INSAR_WARN_PHASE_CLOSURE_LOW_REDUNDANCY: {
    message: "insarPresets.validity.warnings.INSAR_WARN_PHASE_CLOSURE_LOW_REDUNDANCY.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_PHASE_CLOSURE_LOW_REDUNDANCY.mitigation",
  },
  INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL: {
    message: "insarPresets.validity.warnings.INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL.message",
    mitigation:
      "insarPresets.validity.warnings.INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL.mitigation",
  },
  INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN: {
    message: "insarPresets.validity.warnings.INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN.mitigation",
  },
  INSAR_WARN_COSEISMIC_STEP_DATE_MISSING: {
    message: "insarPresets.validity.warnings.INSAR_WARN_COSEISMIC_STEP_DATE_MISSING.message",
    mitigation: "insarPresets.validity.warnings.INSAR_WARN_COSEISMIC_STEP_DATE_MISSING.mitigation",
  },
};

export interface InsarStudyAreaPresetSelectorProps {
  presets?: readonly InsarEmpiricalPresetSpec[];
  selectedPresetId: InsarStudyAreaPresetId | null;
  onSelectPreset: (preset: InsarEmpiricalPresetSpec, band: InsarRadarBand) => void;
  onApplyPreset?: (preset: InsarEmpiricalPresetSpec, band: InsarRadarBand) => void;
  requireConfirmApply?: boolean;
  band?: InsarRadarBand;
  onChangeBand?: (band: InsarRadarBand) => void;
  solidEarthTides: boolean;
  onChangeSolidEarthTides: (value: boolean) => void;
  deramp: "no" | "linear" | "quadratic";
  onChangeDeramp: (value: "no" | "linear" | "quadratic") => void;
  topographicResidual: boolean;
  onChangeTopographicResidual: (value: boolean) => void;
  stepFuncDate: string;
  onChangeStepFuncDate: (value: string) => void;
  tropoMethod: string;
  unwrapErrorMethod: string;
  coherenceThreshold: number;
  inversionWeightFunc?: string | null;
  inversionMaskDataset?: string | null;
  inversionMaskThreshold?: number | null;
  minTempCoh?: number | null;
  shadowMask?: boolean;
  networkTempBaseMax?: number | null;
  networkPerpBaseMax?: number | null;
  networkConnNumMax?: number | null;
  unwrapConnCompMinArea?: number | null;
  unwrapErrorBridgePtsRadius?: number | null;
  unwrapErrorRamp?: string | null;
  ionosphericDelayMethod?: string | null;
  hyp3Looks?: string | null;
  hyp3PhaseFilter?: number | null;
  sourceKind?: string | null;
  nisarApplyIonosphere?: boolean;
}

export function InsarStudyAreaPresetSelector({
  presets = INSAR_STUDY_AREA_PRESETS_FALLBACK,
  selectedPresetId,
  onSelectPreset,
  onApplyPreset,
  requireConfirmApply = false,
  band: controlledBand,
  onChangeBand,
  solidEarthTides,
  onChangeSolidEarthTides,
  deramp,
  onChangeDeramp,
  topographicResidual,
  onChangeTopographicResidual,
  stepFuncDate,
  onChangeStepFuncDate,
  tropoMethod,
  unwrapErrorMethod,
  coherenceThreshold,
  inversionWeightFunc,
  inversionMaskDataset,
  inversionMaskThreshold,
  minTempCoh,
  shadowMask,
  networkTempBaseMax,
  networkPerpBaseMax,
  networkConnNumMax,
  unwrapConnCompMinArea,
  unwrapErrorBridgePtsRadius,
  unwrapErrorRamp,
  ionosphericDelayMethod,
  hyp3Looks,
  hyp3PhaseFilter,
  sourceKind,
  nisarApplyIonosphere,
}: InsarStudyAreaPresetSelectorProps) {
  const { t } = useI18n();
  const [internalBand, setInternalBand] = useState<InsarRadarBand>(
    sourceKind === "nisar_gunw" ? "l_band" : "c_band",
  );
  const [pendingPresetId, setPendingPresetId] = useState<InsarStudyAreaPresetId | null>(null);

  const activeBand: InsarRadarBand = controlledBand ?? internalBand;
  const setActiveBand = (next: InsarRadarBand) => {
    if (controlledBand === undefined) {
      setInternalBand(next);
    }
    onChangeBand?.(next);
  };

  useEffect(() => {
    if (controlledBand === undefined) {
      setInternalBand(sourceKind === "nisar_gunw" ? "l_band" : "c_band");
    }
  }, [sourceKind, controlledBand]);

  useEffect(() => {
    setPendingPresetId(null);
  }, [selectedPresetId, requireConfirmApply]);

  const activePreset = selectedPresetId
    ? presets.find((p) => p.id === selectedPresetId) ?? null
    : null;
  const pendingPreset = pendingPresetId
    ? presets.find((p) => p.id === pendingPresetId) ?? null
    : null;
  const previewPreset = pendingPreset ?? activePreset;

  const commitPreset = (preset: InsarEmpiricalPresetSpec) => {
    if (onApplyPreset) {
      onApplyPreset(preset, activeBand);
    } else {
      onSelectPreset(preset, activeBand);
    }
    setPendingPresetId(null);
  };

  const buildCurrentConfig = (): InsarPresetCurrentConfig => ({
    networkMinCoherence: Number.isFinite(coherenceThreshold) ? coherenceThreshold : undefined,
    ...(networkTempBaseMax !== undefined ? { networkTempBaseMax } : {}),
    ...(networkPerpBaseMax != null && Number.isFinite(networkPerpBaseMax)
      ? { networkPerpBaseMax }
      : {}),
    ...(networkConnNumMax !== undefined ? { networkConnNumMax } : {}),
    unwrapErrorMethod,
    ...(unwrapConnCompMinArea != null && Number.isFinite(unwrapConnCompMinArea)
      ? { unwrapConnCompMinArea }
      : {}),
    ...(unwrapErrorBridgePtsRadius != null && Number.isFinite(unwrapErrorBridgePtsRadius)
      ? { unwrapErrorBridgePtsRadius }
      : {}),
    ...(unwrapErrorRamp !== undefined ? { unwrapErrorRamp: unwrapErrorRamp ?? "" } : {}),
    ...(inversionWeightFunc !== undefined
      ? { inversionWeightFunc: inversionWeightFunc ?? "" }
      : {}),
    ...(inversionMaskDataset !== undefined
      ? { inversionMaskDataset: inversionMaskDataset ?? "" }
      : {}),
    ...(inversionMaskThreshold != null && Number.isFinite(inversionMaskThreshold)
      ? { inversionMaskThreshold }
      : {}),
    ...(minTempCoh != null && Number.isFinite(minTempCoh) ? { minTempCoh } : {}),
    ...(shadowMask !== undefined ? { shadowMask } : {}),
    solidEarthTides,
    ...(ionosphericDelayMethod !== undefined && ionosphericDelayMethod !== null
      ? { ionosphericDelayMethod }
      : {}),
    ...(sourceKind !== undefined ? { sourceKind } : {}),
    ...(sourceKind === "nisar_gunw" || (activeBand === "l_band" && sourceKind == null)
      ? { nisarApplyIonosphere }
      : {}),
    tropoMethod,
    deramp,
    topographicResidual,
    stepFuncDate,
    ...(hyp3Looks !== undefined ? { hyp3Looks } : {}),
    ...(hyp3PhaseFilter !== undefined ? { hyp3PhaseFilter } : {}),
  });

  const currentConfig = buildCurrentConfig();

  const handlePresetClick = (preset: InsarEmpiricalPresetSpec) => {
    if (requireConfirmApply) {
      if (
        preset.id === selectedPresetId &&
        computePresetParameterDiff(currentConfig, preset, activeBand).changedCount === 0
      ) {
        setPendingPresetId(null);
        return;
      }
      setPendingPresetId(preset.id);
    } else {
      commitPreset(preset);
    }
  };

  const drift = activePreset
    ? evaluatePresetDrift(
        activePreset,
        {
          networkMinCoherence: Number.isFinite(coherenceThreshold) ? coherenceThreshold : undefined,
          solidEarthTides,
          deramp,
          topographicResidual,
          tropoMethod: tropoMethod as InsarEmpiricalPresetSpec["mintpy"]["tropoMethod"],
          unwrapErrorMethod:
            unwrapErrorMethod as InsarEmpiricalPresetSpec["mintpy"]["unwrapErrorMethod"],
          ...(unwrapErrorRamp !== undefined
            ? {
                unwrapErrorRamp: (unwrapErrorRamp ??
                  "no") as InsarEmpiricalPresetSpec["mintpy"]["unwrapErrorRamp"],
              }
            : {}),
          ...(inversionWeightFunc !== undefined
            ? {
                inversionWeightFunc: (inversionWeightFunc ??
                  "") as InsarEmpiricalPresetSpec["mintpy"]["inversionWeightFunc"],
              }
            : {}),
          ...(inversionMaskDataset !== undefined
            ? {
                inversionMaskDataset: (inversionMaskDataset ??
                  "no") as InsarEmpiricalPresetSpec["mintpy"]["inversionMaskDataset"],
              }
            : {}),
          ...(inversionMaskThreshold != null && Number.isFinite(inversionMaskThreshold)
            ? { inversionMaskThreshold }
            : {}),
        },
        sourceKind,
      )
    : null;

  const diff = previewPreset
    ? computePresetParameterDiff(currentConfig, previewPreset, activeBand)
    : null;

  const redlines = evaluateInsarPresetRedlines({
    presetId: selectedPresetId,
    deramp,
    tropoMethod,
    unwrapErrorMethod,
    topographicResidual,
    topographicResidualStepFuncDate: stepFuncDate,
    inversionMaskDataset,
    sourceKind,
    nisarApplyIonosphere,
  });

  const showStepFuncDate =
    topographicResidual &&
    (selectedPresetId === "earthquake_co_postseismic" ||
      selectedPresetId === "volcanic_deformation" ||
      stepFuncDate.trim().length > 0);

  const previewBandAdaptation = previewPreset
    ? getBandAdaptation(previewPreset, activeBand)
    : null;
  const previewCitations = previewPreset ? getAllPresetCitations(previewPreset) : [];

  return (
    <section
      data-testid="insar-study-area-preset-section"
      className="rounded-sp-sm border border-sp-line bg-sp-surface/60 p-3 space-y-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="text-xs font-semibold text-sp-text">
            {t("insarPresets.title")}
          </div>
          <div className="text-xs text-sp-text-muted">{t("insarPresets.hint")}</div>
        </div>
        {activePreset && drift?.hasOverrides && (
          <button
            type="button"
            data-testid="insar-preset-reset-btn"
            onClick={() => commitPreset(activePreset)}
            className="eo-settings-btn-secondary h-7 whitespace-nowrap shrink-0 px-2 text-xs"
          >
            <RotateCcw className="h-3 w-3 shrink-0" strokeWidth={1.75} />
            <span>{t("insarPresets.resetBtn")}</span>
          </button>
        )}
      </div>

      <div
        role="group"
        aria-label={t("insarPresets.bandToggleLabel")}
        data-testid="insar-band-toggle"
        className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5"
      >
        <span className="inline-flex items-center gap-1 whitespace-nowrap text-xs font-medium text-sp-text-secondary">
          <Waves className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          <span>{t("insarPresets.bandToggleLabel")}</span>
        </span>
        <div className="inline-flex rounded-sp-sm border border-sp-line bg-sp-surface p-0.5">
          {(["c_band", "l_band"] as const).map((b) => {
            const isActive = activeBand === b;
            return (
              <button
                key={b}
                type="button"
                data-testid={`insar-band-btn-${b}`}
                aria-pressed={isActive}
                onClick={() => setActiveBand(b)}
                className={cn(
                  "rounded-sp-sm px-2 py-0.5 text-xs font-medium whitespace-nowrap transition-colors",
                  isActive
                    ? "eo-settings-btn-primary"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                {b === "c_band"
                  ? t("insarPresets.bandCBand")
                  : t("insarPresets.bandLBand")}
              </button>
            );
          })}
        </div>
      </div>

      <div
        role="group"
        aria-label={t("insarPresets.title")}
        className="grid grid-cols-2 sm:grid-cols-3 gap-2"
      >
        {presets.map((preset) => {
          const isSelected = preset.id === selectedPresetId;
          const isPending = preset.id === pendingPresetId;
          const label = t(PRESET_LABEL_KEYS[preset.id]);
          return (
            <button
              key={preset.id}
              type="button"
              data-testid={`insar-preset-btn-${preset.id}`}
              aria-pressed={isSelected || isPending}
              onClick={() => handlePresetClick(preset)}
              className={cn(
                "rounded-sp-sm border px-2 py-1.5 text-left text-xs font-medium transition-colors truncate",
                isSelected
                  ? "eo-settings-btn-primary border-transparent"
                  : isPending
                    ? "border-sp-accent bg-sp-accent/10 text-sp-accent"
                    : "border-sp-line bg-sp-card text-sp-text-secondary hover:border-sp-text-muted hover:text-sp-text",
              )}
              title={label}
            >
              {label}
            </button>
          );
        })}
      </div>

      {previewPreset && (
        <div
          data-testid="insar-preset-provenance"
          className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2 space-y-2"
        >
          <div className="flex flex-wrap items-center justify-between gap-1.5">
            <span className="inline-flex items-center gap-1 text-xs font-medium text-sp-text">
              <BookOpen className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
              <span>{t("insarPresets.provenanceLabel")}</span>
            </span>
            <div className="flex flex-wrap items-center gap-1">
              <span
                data-testid="insar-preset-workflow-badge"
                className="whitespace-nowrap shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary"
              >
                {previewPreset.workflowMode === "dinsar_single_pair_or_mintpy_postseismic"
                  ? t("insarPresets.workflowModeDinsarOrPostseismic")
                  : previewPreset.workflowMode === "dinsar_single_pair"
                    ? t("insarPresets.workflowModeDinsarSinglePair")
                    : t("insarPresets.workflowModeMintpySbas")}
              </span>
              {activePreset && previewPreset.id === activePreset.id && drift?.hasOverrides && (
                <span
                  data-testid="insar-preset-custom-badge"
                  className="whitespace-nowrap shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary"
                >
                  {t("insarPresets.customBadge", { count: drift.overriddenKeys.length })}
                </span>
              )}
            </div>
          </div>

          <p className="text-xs leading-relaxed text-sp-text-muted">
            {t(PRESET_RATIONALE_KEYS[previewPreset.id])}
          </p>

          {previewBandAdaptation && (
            <div className="flex flex-wrap items-center gap-1.5 text-xs text-sp-text-secondary">
              <span className="whitespace-nowrap rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono tabular-nums">
                λ/4 ≤ {previewBandAdaptation.maxPhaseGradientCmPerPx} cm/px
              </span>
              {previewPreset.dinsarPreset && (
                <span className="whitespace-nowrap rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono tabular-nums">
                  {t("insarPresets.dinsarPotThreshold", {
                    limit: previewBandAdaptation.maxPhaseGradientCmPerPx,
                  })}
                </span>
              )}
            </div>
          )}

          {(previewPreset.validityBoundaries?.length ?? 0) > 0 && (() => {
            // Deduplicate boundaries sharing the same metric (e.g. alpine/volcano tropo_method),
            // preferring the stricter prohibition rule while combining rationales so no context is lost.
            const grouped = new Map<
              string,
              { primary: NonNullable<InsarEmpiricalPresetSpec["validityBoundaries"]>[number]; extras: NonNullable<InsarEmpiricalPresetSpec["validityBoundaries"]> }
            >();
            for (const vb of previewPreset.validityBoundaries ?? []) {
              const existing = grouped.get(vb.metric);
              if (!existing) {
                grouped.set(vb.metric, { primary: vb, extras: [] });
              } else {
                const vbIsStricter =
                  vb.code.includes("NO_HEIGHT_CORRELATION") &&
                  !existing.primary.code.includes("NO_HEIGHT_CORRELATION");
                if (vbIsStricter) {
                  grouped.set(vb.metric, {
                    primary: vb,
                    extras: [existing.primary, ...existing.extras],
                  });
                } else {
                  existing.extras.push(vb);
                }
              }
            }
            const dedupedBoundaries = Array.from(grouped.values());
            return (
            <div
              data-testid="insar-preset-validity-boundaries"
              className="space-y-1 border-t border-sp-line pt-1.5"
            >
              <div className="text-xs font-medium text-sp-text-secondary">
                {t("insarPresets.validity.sectionTitle")}
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                {dedupedBoundaries.map(({ primary: vb, extras }, idx) => {
                  const limitKeys = BOUNDARY_LIMIT_KEYS[vb.code];
                  const limitText = limitKeys
                    ? t(activeBand === "l_band" ? limitKeys.l : limitKeys.c)
                    : activeBand === "l_band"
                      ? vb.lBandLimit
                      : vb.cBandLimit;
                  const metricKey = BOUNDARY_METRIC_KEYS[vb.metric];
                  const metricText = metricKey ? t(metricKey) : vb.metric;
                  const summaryTexts = [vb, ...extras].map((entry) => {
                    const key = BOUNDARY_KEYS[entry.code];
                    return key ? t(key) : entry.rationale;
                  });
                  const spanFullOddTail =
                    idx === dedupedBoundaries.length - 1 &&
                    dedupedBoundaries.length % 2 === 1;
                  return (
                    <div
                      key={vb.code}
                      data-testid={`insar-preset-validity-${vb.code}`}
                      className={cn(
                        "rounded-sp-sm border border-sp-line bg-sp-surface/70 px-2 py-1 text-xs leading-snug",
                        spanFullOddTail && "sm:col-span-2",
                      )}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-1">
                        <span className="text-xs font-semibold text-sp-text">
                          {metricText}
                        </span>
                        <span className="break-words max-w-full rounded-sp-sm border border-sp-line bg-sp-card px-1.5 py-0.25 text-xs text-sp-text-secondary tabular-nums">
                          {limitText}
                        </span>
                      </div>
                      <div className="mt-0.5 text-sp-text-muted">
                        {summaryTexts.join(" ")}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
            );
          })()}

          {(previewPreset.failureWarnings?.length ?? 0) > 0 && (
            <div
              data-testid="insar-preset-failure-warnings"
              className="space-y-1 border-t border-sp-line pt-1.5"
            >
              <div className="text-xs font-medium text-sp-text-secondary">
                {t("insarPresets.validity.warningsTitle")}
              </div>
              <div className="space-y-1">
                {(previewPreset.failureWarnings ?? []).map((fw) => {
                  const isCritical = fw.severity === "critical";
                  const warningKeys = WARNING_KEYS[fw.code];
                  return (
                    <div
                      key={fw.code}
                      data-testid={`insar-preset-warning-${fw.code}`}
                      className={cn(
                        "flex items-start gap-1.5 rounded-sp-sm border border-sp-line px-2 py-1 text-xs leading-snug",
                        isCritical
                          ? "bg-sp-danger-bg/60 text-sp-danger-text"
                          : "bg-sp-warning-bg/60 text-sp-warning-text",
                      )}
                    >
                      {isCritical ? (
                        <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      ) : (
                        <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      )}
                      <div className="min-w-0 space-y-0.5">
                        <div>
                          <span className="mr-1 whitespace-nowrap font-semibold">
                            {isCritical
                              ? t("insarPresets.validity.severityCritical")
                              : t("insarPresets.validity.severityWarning")}
                          </span>
                          <span>{warningKeys ? t(warningKeys.message) : fw.message}</span>
                        </div>
                        <div className="text-xs opacity-90">
                          <span className="mr-1 font-medium">
                            {t("insarPresets.validity.mitigationLabel")}:
                          </span>
                          <span>{warningKeys ? t(warningKeys.mitigation) : fw.mitigation}</span>
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {previewCitations.length > 0 && (
            <div
              data-testid="insar-preset-citations"
              className="flex flex-wrap items-center gap-x-2.5 gap-y-1 border-t border-sp-line pt-1.5 text-xs text-sp-text-muted"
            >
              <span className="whitespace-nowrap font-medium text-sp-text-secondary">
                {t("insarPresets.citationsTitle")}:
              </span>
              {previewCitations.map((c) => (
                <a
                  key={c.url}
                  href={c.url}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex items-center gap-0.5 text-sp-accent hover:underline"
                >
                  <span>{c.label}</span>
                  <ExternalLink className="h-2.5 w-2.5 shrink-0" />
                </a>
              ))}
            </div>
          )}
        </div>
      )}

      {previewPreset && diff && (
        <InsarPresetDiffPreview
          preset={previewPreset}
          band={activeBand}
          diff={diff}
          isPendingSelection={pendingPreset !== null}
          defaultExpanded={pendingPreset !== null}
          onApply={
            pendingPreset !== null || (activePreset && (onApplyPreset || diff.changedCount > 0))
              ? () => commitPreset(previewPreset)
              : undefined
          }
          onCancel={
            pendingPreset !== null ? () => setPendingPresetId(null) : undefined
          }
        />
      )}

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 items-start pt-2 border-t border-sp-line">
        <div className="space-y-1 min-w-0">
          <label className="text-xs font-medium text-sp-text-secondary">
            {t("insarPresets.derampLabel")}
          </label>
          <SpSelect
            aria-label={t("insarPresets.derampLabel")}
            data-testid="insar-deramp-select"
            value={deramp}
            onChange={(value) => {
              if (value === "linear" || value === "quadratic" || value === "no") {
                onChangeDeramp(value);
              }
            }}
            options={[
              { value: "no", label: t("insarPresets.derampNo") },
              { value: "linear", label: t("insarPresets.derampLinear") },
              { value: "quadratic", label: t("insarPresets.derampQuadratic") },
            ]}
          />
        </div>

        <div className="rounded-sp-sm border border-sp-line bg-sp-card/60 px-2.5 py-2 space-y-1.5 min-w-0">
          <label className="group flex items-center gap-2 cursor-pointer select-none text-xs text-sp-text">
            <Checkbox
              data-testid="insar-solid-earth-tides-toggle"
              checked={solidEarthTides}
              onChange={(e) => onChangeSolidEarthTides(e.target.checked)}
            />
            <span>{t("insarPresets.solidEarthTidesLabel")}</span>
          </label>

          <label className="group flex items-center gap-2 cursor-pointer select-none text-xs text-sp-text">
            <Checkbox
              data-testid="insar-topo-residual-toggle"
              checked={topographicResidual}
              onChange={(e) => onChangeTopographicResidual(e.target.checked)}
            />
            <span>{t("insarPresets.topoResidualLabel")}</span>
          </label>
        </div>

        {showStepFuncDate && (
          <div className="space-y-1 sm:col-span-2">
            <label
              htmlFor="insar-step-func-date-input"
              className="text-xs font-medium text-sp-text-secondary"
            >
              {t("insarPresets.stepFuncDateLabel")}
            </label>
            <input
              id="insar-step-func-date-input"
              data-testid="insar-step-func-date-input"
              type="text"
              value={stepFuncDate}
              onChange={(e) => onChangeStepFuncDate(e.target.value)}
              placeholder={t("insarPresets.stepFuncDatePlaceholder")}
              className="eo-settings-input h-8 w-full px-2.5 font-mono text-xs tabular-nums"
            />
          </div>
        )}
      </div>

      {redlines.length > 0 && (
        <div
          role="status"
          data-testid="insar-preset-redline-warnings"
          className="space-y-1.5 pt-1"
        >
          {redlines.map((item) => {
            const isError = item.severity === "error";
            const isInfo = item.severity === "info";
            return (
              <div
                key={item.code}
                data-testid={`insar-redline-${item.code}`}
                className={cn(
                  "flex items-start gap-2 rounded-sp-sm border px-2.5 py-1.5 text-xs leading-relaxed",
                  isError
                    ? "border-sp-line bg-sp-danger-bg text-sp-danger-text"
                    : isInfo
                      ? "border-sp-line bg-sp-card text-sp-text-secondary"
                      : "border-sp-line bg-sp-warning-bg text-sp-warning-text",
                )}
              >
                {isError ? (
                  <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                ) : isInfo ? (
                  <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                ) : (
                  <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                )}
                <span>{t(REDLINE_KEY_MAP[item.code])}</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
