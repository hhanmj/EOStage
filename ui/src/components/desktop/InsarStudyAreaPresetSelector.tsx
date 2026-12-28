import { AlertTriangle, BookOpen, Info, RotateCcw, ShieldAlert } from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { SpSelect } from "@/components/ui/SpSelect";
import {
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  evaluateInsarPresetRedlines,
  evaluatePresetDrift,
  type InsarEmpiricalPresetSpec,
  type InsarPresetRedlineCode,
  type InsarStudyAreaPresetId,
} from "@/lib/insarEmpiricalPresets";

const REDLINE_KEY_MAP: Record<InsarPresetRedlineCode, MessageKey> = {
  coseismic_deramp: "panels.hyp3.redlineCoseismicDeramp",
  volcano_deramp: "panels.hyp3.redlineVolcanoDeramp",
  permafrost_deramp: "panels.hyp3.redlinePermafrostDeramp",
  tropo_height_correlation_bias: "panels.hyp3.redlineTropoHeightCorr",
  l_band_ionosphere_off: "panels.hyp3.redlineLBandIonoOff",
  nisar_zero_redundancy_coh: "panels.hyp3.redlineNisarZeroRedundancy",
  coseismic_missing_step_date: "panels.hyp3.redlineMissingStepDate",
  invalid_step_func_date: "panels.hyp3.redlineInvalidStepFuncDate",
  mining_phase_closure_low_redundancy: "panels.hyp3.redlineMiningPhaseClosure",
};

const PRESET_LABEL_KEYS: Record<InsarStudyAreaPresetId, MessageKey> = {
  urban_subsidence: "panels.hyp3.presetLabelUrbanSubsidence",
  alpine_vegetated_landslide: "panels.hyp3.presetLabelAlpineLandslide",
  mining_large_gradient_collapse: "panels.hyp3.presetLabelMiningCollapse",
  volcanic_deformation: "panels.hyp3.presetLabelVolcanicDeformation",
  permafrost_seasonal_freeze_thaw: "panels.hyp3.presetLabelPermafrostFreezeThaw",
  earthquake_co_postseismic: "panels.hyp3.presetLabelEarthquakeCoseismic",
};

const PRESET_RATIONALE_KEYS: Record<InsarStudyAreaPresetId, MessageKey> = {
  urban_subsidence: "panels.hyp3.presetRationaleUrbanSubsidence",
  alpine_vegetated_landslide: "panels.hyp3.presetRationaleAlpineLandslide",
  mining_large_gradient_collapse: "panels.hyp3.presetRationaleMiningCollapse",
  volcanic_deformation: "panels.hyp3.presetRationaleVolcanicDeformation",
  permafrost_seasonal_freeze_thaw: "panels.hyp3.presetRationalePermafrostFreezeThaw",
  earthquake_co_postseismic: "panels.hyp3.presetRationaleEarthquakeCoseismic",
};

export interface InsarStudyAreaPresetSelectorProps {
  presets?: readonly InsarEmpiricalPresetSpec[];
  selectedPresetId: InsarStudyAreaPresetId | null;
  onSelectPreset: (preset: InsarEmpiricalPresetSpec) => void;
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
  sourceKind?: string | null;
  nisarApplyIonosphere?: boolean;
}

export function InsarStudyAreaPresetSelector({
  presets = INSAR_STUDY_AREA_PRESETS_FALLBACK,
  selectedPresetId,
  onSelectPreset,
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
  sourceKind,
  nisarApplyIonosphere,
}: InsarStudyAreaPresetSelectorProps) {
  const { t } = useI18n();
  const activePreset = selectedPresetId ? presets.find((p) => p.id === selectedPresetId) ?? null : null;

  const drift = activePreset
    ? evaluatePresetDrift(
        activePreset,
        {
          networkMinCoherence: Number.isFinite(coherenceThreshold) ? coherenceThreshold : undefined,
          solidEarthTides,
          deramp,
          topographicResidual,
          tropoMethod: tropoMethod as InsarEmpiricalPresetSpec["mintpy"]["tropoMethod"],
          unwrapErrorMethod: unwrapErrorMethod as InsarEmpiricalPresetSpec["mintpy"]["unwrapErrorMethod"],
          ...(inversionWeightFunc ? { inversionWeightFunc: inversionWeightFunc as InsarEmpiricalPresetSpec["mintpy"]["inversionWeightFunc"] } : {}),
          ...(inversionMaskDataset ? { inversionMaskDataset: inversionMaskDataset as InsarEmpiricalPresetSpec["mintpy"]["inversionMaskDataset"] } : {}),
          ...(inversionMaskThreshold != null && Number.isFinite(inversionMaskThreshold)
            ? { inversionMaskThreshold }
            : {}),
        },
        sourceKind,
      )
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

  return (
    <section data-testid="insar-study-area-preset-section" className="rounded-sp-sm border border-sp-line bg-sp-surface/60 p-2.5 space-y-2.5">
      <div className="flex items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="text-xs font-semibold text-sp-text">{t("panels.hyp3.presetSelectorTitle")}</div>
          <div className="text-xs text-sp-text-muted">{t("panels.hyp3.presetSelectorHint")}</div>
        </div>
        {activePreset && drift?.hasOverrides && (
          <button type="button" data-testid="insar-preset-reset-btn" onClick={() => onSelectPreset(activePreset)} className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0">
            <RotateCcw className="h-3 w-3" strokeWidth={1.75} />
            <span>{t("panels.hyp3.presetResetToDefaultBtn")}</span>
          </button>
        )}
      </div>

      <div role="group" aria-label={t("panels.hyp3.presetSelectorTitle")} className="grid grid-cols-2 gap-1.5">
        {presets.map((preset) => {
          const isSelected = preset.id === selectedPresetId;
          const label = t(PRESET_LABEL_KEYS[preset.id]);
          return (
            <button
              key={preset.id}
              type="button"
              data-testid={`insar-preset-btn-${preset.id}`}
              aria-pressed={isSelected}
              onClick={() => onSelectPreset(preset)}
              className={cn(
                "rounded-sp-sm border px-2 py-1.5 text-left text-xs font-medium transition-colors truncate",
                isSelected
                  ? "eo-settings-btn-primary border-transparent"
                  : "border-sp-line bg-sp-card text-sp-text-secondary hover:border-sp-text-muted hover:text-sp-text",
              )}
              title={label}
            >
              {label}
            </button>
          );
        })}
      </div>

      {activePreset && (
        <div data-testid="insar-preset-provenance" className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2 space-y-1">
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1 text-xs font-medium text-sp-text">
              <BookOpen className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
              <span>{t("panels.hyp3.presetProvenanceLabel")}</span>
            </span>
            {drift?.hasOverrides && (
              <span data-testid="insar-preset-custom-badge" className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary">
                {t("panels.hyp3.presetCustomBadge", { count: drift.overriddenKeys.length })}
              </span>
            )}
          </div>
          <p className="text-xs leading-relaxed text-sp-text-muted">{t(PRESET_RATIONALE_KEYS[activePreset.id])}</p>
        </div>
      )}

      <div className="space-y-2 pt-1 border-t border-sp-line">
        <label className="flex items-center gap-2 cursor-pointer select-none text-xs text-sp-text">
          <input type="checkbox" data-testid="insar-solid-earth-tides-toggle" checked={solidEarthTides} onChange={(e) => onChangeSolidEarthTides(e.target.checked)} className="h-3.5 w-3.5 accent-sp-accent-fill" />
          <span>{t("panels.hyp3.presetSolidEarthTidesLabel")}</span>
        </label>

        <div className="space-y-1">
          <label className="text-xs font-medium text-sp-text-secondary">{t("panels.hyp3.presetDerampLabel")}</label>
          <SpSelect
            data-testid="insar-deramp-select"
            value={deramp}
            onChange={(value) => {
              if (value === "linear" || value === "quadratic" || value === "no") onChangeDeramp(value);
            }}
            options={[
              { value: "no", label: t("panels.hyp3.presetDerampNo") },
              { value: "linear", label: t("panels.hyp3.presetDerampLinear") },
              { value: "quadratic", label: t("panels.hyp3.presetDerampQuadratic") },
            ]}
          />
        </div>

        <label className="flex items-center gap-2 cursor-pointer select-none text-xs text-sp-text">
          <input type="checkbox" data-testid="insar-topo-residual-toggle" checked={topographicResidual} onChange={(e) => onChangeTopographicResidual(e.target.checked)} className="h-3.5 w-3.5 accent-sp-accent-fill" />
          <span>{t("panels.hyp3.presetTopoResidualLabel")}</span>
        </label>

        {showStepFuncDate && (
          <div className="space-y-1">
            <label htmlFor="insar-step-func-date-input" className="text-xs font-medium text-sp-text-secondary">
              {t("panels.hyp3.presetStepFuncDateLabel")}
            </label>
            <input
              id="insar-step-func-date-input"
              data-testid="insar-step-func-date-input"
              type="text"
              value={stepFuncDate}
              onChange={(e) => onChangeStepFuncDate(e.target.value)}
              placeholder={t("panels.hyp3.presetStepFuncDatePlaceholder")}
              className="eo-settings-input h-8 w-full px-2.5 font-mono text-xs tabular-nums"
            />
          </div>
        )}
      </div>

      {redlines.length > 0 && (
        <div role="status" data-testid="insar-preset-redline-warnings" className="space-y-1.5 pt-1">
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
                {isError ? <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" /> : isInfo ? <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" /> : <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />}
                <span>{t(REDLINE_KEY_MAP[item.code])}</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
