import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  ChevronDown,
  ChevronUp,
  Info,
  ShieldAlert,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import type {
  InsarDiffRationaleKey,
  InsarEmpiricalPresetSpec,
  InsarPresetDiffParameterKey,
  InsarPresetDiffResult,
  InsarRadarBand,
} from "@/lib/insarEmpiricalPresets";

const PARAM_LABEL_KEYS: Record<InsarPresetDiffParameterKey, MessageKey> = {
  networkMinCoherence: "insarPresets.diff.paramLabels.networkMinCoherence",
  networkTempBaseMax: "insarPresets.diff.paramLabels.networkTempBaseMax",
  networkPerpBaseMax: "insarPresets.diff.paramLabels.networkPerpBaseMax",
  networkConnNumMax: "insarPresets.diff.paramLabels.networkConnNumMax",
  referenceMinCoherence: "insarPresets.diff.paramLabels.referenceMinCoherence",
  unwrapErrorMethod: "insarPresets.diff.paramLabels.unwrapErrorMethod",
  unwrapConnCompMinArea: "insarPresets.diff.paramLabels.unwrapConnCompMinArea",
  unwrapErrorBridgePtsRadius: "insarPresets.diff.paramLabels.unwrapErrorBridgePtsRadius",
  unwrapErrorRamp: "insarPresets.diff.paramLabels.unwrapErrorRamp",
  inversionWeightFunc: "insarPresets.diff.paramLabels.inversionWeightFunc",
  inversionMaskDataset: "insarPresets.diff.paramLabels.inversionMaskDataset",
  inversionMaskThreshold: "insarPresets.diff.paramLabels.inversionMaskThreshold",
  minTempCoh: "insarPresets.diff.paramLabels.minTempCoh",
  shadowMask: "insarPresets.diff.paramLabels.shadowMask",
  solidEarthTides: "insarPresets.diff.paramLabels.solidEarthTides",
  ionosphericDelayMethod: "insarPresets.diff.paramLabels.ionosphericDelayMethod",
  tropoMethod: "insarPresets.diff.paramLabels.tropoMethod",
  deramp: "insarPresets.diff.paramLabels.deramp",
  topographicResidual: "insarPresets.diff.paramLabels.topographicResidual",
  topographicResidualPolyOrder: "insarPresets.diff.paramLabels.topographicResidualPolyOrder",
  residualRmsCutoff: "insarPresets.diff.paramLabels.residualRmsCutoff",
  timeFuncPolynomial: "insarPresets.diff.paramLabels.timeFuncPolynomial",
  timeFuncPeriodic: "insarPresets.diff.paramLabels.timeFuncPeriodic",
  stepFuncDate: "insarPresets.diff.paramLabels.stepFuncDate",
  hyp3Looks: "insarPresets.diff.paramLabels.hyp3Looks",
  hyp3PhaseFilter: "insarPresets.diff.paramLabels.hyp3PhaseFilter",
};

const RATIONALE_KEYS: Record<InsarDiffRationaleKey, MessageKey> = {
  defaultMatch: "insarPresets.diff.rationales.defaultMatch",
  alignToPreset: "insarPresets.diff.rationales.alignToPreset",
  bandTempBase: "insarPresets.diff.rationales.bandTempBase",
  bandPerpBase: "insarPresets.diff.rationales.bandPerpBase",
  bandConnCompArea: "insarPresets.diff.rationales.bandConnCompArea",
  bandIonoSplitSpectrum: "insarPresets.diff.rationales.bandIonoSplitSpectrum",
  bandMinTempCoh: "insarPresets.diff.rationales.bandMinTempCoh",
  coseismicDerampGuard: "insarPresets.diff.rationales.coseismicDerampGuard",
  volcanoDerampGuard: "insarPresets.diff.rationales.volcanoDerampGuard",
  permafrostDerampGuard: "insarPresets.diff.rationales.permafrostDerampGuard",
  tropoHeightCorrGuard: "insarPresets.diff.rationales.tropoHeightCorrGuard",
  volcanoTropoWeatherRequired: "insarPresets.diff.rationales.volcanoTropoWeatherRequired",
  alpineShadowMaskRequired: "insarPresets.diff.rationales.alpineShadowMaskRequired",
  miningPhaseClosureGuard: "insarPresets.diff.rationales.miningPhaseClosureGuard",
  miningAliasingGuard: "insarPresets.diff.rationales.miningAliasingGuard",
  coseismicStepDateRequired: "insarPresets.diff.rationales.coseismicStepDateRequired",
  permafrostWinterBridgeInfo: "insarPresets.diff.rationales.permafrostWinterBridgeInfo",
  nisarAvgSpatialCohInfo: "insarPresets.diff.rationales.nisarAvgSpatialCohInfo",
};

export interface InsarPresetDiffPreviewProps {
  preset: InsarEmpiricalPresetSpec;
  band: InsarRadarBand;
  diff: InsarPresetDiffResult;
  isPendingSelection?: boolean;
  defaultExpanded?: boolean;
  onApply?: () => void;
  onCancel?: () => void;
}

function formatLocalizedScalar(
  raw: string,
  t: (key: MessageKey) => string,
): string {
  switch (raw) {
    case "unrestricted":
      return t("insarPresets.diff.unrestrictedLabel");
    case "auto":
      return t("insarPresets.diff.autoLabel");
    case "yes":
      return t("insarPresets.diff.enabledLabel");
    case "no":
    case "none":
      return t("insarPresets.diff.disabledLabel");
    case "bridging":
      return t("panels.hyp3.inversionUnwrapBridging");
    case "phase_closure":
      return t("panels.hyp3.inversionUnwrapPhaseClosure");
    case "bridging+phase_closure":
    case "bridging_phase_closure":
      return t("panels.hyp3.inversionUnwrapBridgingPhaseClosure");
    case "linear":
      return t("insarPresets.diff.linearLabel");
    case "quadratic":
      return t("insarPresets.diff.quadraticLabel");
    default:
      return raw;
  }
}

export function InsarPresetDiffPreview({
  preset,
  band,
  diff,
  isPendingSelection = false,
  defaultExpanded = false,
  onApply,
  onCancel,
}: InsarPresetDiffPreviewProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState<boolean>(
    defaultExpanded || isPendingSelection || diff.hasGuardrailChanges,
  );
  const [showAllRows, setShowAllRows] = useState<boolean>(false);
  const prevPresetIdRef = useRef(preset.id);
  const prevPendingRef = useRef(isPendingSelection);
  const prevHasGuardrailRef = useRef(diff.hasGuardrailChanges);

  useEffect(() => {
    const presetChanged = prevPresetIdRef.current !== preset.id;
    const pendingChanged = prevPendingRef.current !== isPendingSelection;
    const guardrailRose = !prevHasGuardrailRef.current && diff.hasGuardrailChanges;

    if (presetChanged || pendingChanged) {
      setShowAllRows(false);
    }
    if (isPendingSelection || guardrailRose) {
      setExpanded(true);
    } else if (pendingChanged && !isPendingSelection && !diff.hasGuardrailChanges && !defaultExpanded) {
      setExpanded(false);
    } else if (presetChanged && !defaultExpanded && !diff.hasGuardrailChanges) {
      setExpanded(false);
    }

    prevPresetIdRef.current = preset.id;
    prevPendingRef.current = isPendingSelection;
    prevHasGuardrailRef.current = diff.hasGuardrailChanges;
  }, [preset.id, isPendingSelection, diff.hasGuardrailChanges, defaultExpanded]);

  const isExpanded = expanded || isPendingSelection;
  const bandLabel =
    band === "l_band" ? t("insarPresets.bandLBand") : t("insarPresets.bandCBand");
  const bandDetail =
    band === "l_band"
      ? t("insarPresets.bandLBandDetail")
      : t("insarPresets.bandCBandDetail");

  const highlightedRows = diff.rows.filter(
    (row) =>
      row.changed ||
      row.severity === "guardrail" ||
      (row.rationaleKey === "miningAliasingGuard" && row.currentValue === "—"),
  );
  const visibleRows = showAllRows
    ? diff.rows
    : highlightedRows.length > 0
      ? highlightedRows
      : diff.rows;

  const isCoseismic = preset.id === "earthquake_co_postseismic";

  return (
    <div
      data-testid="insar-preset-diff-preview"
      className={cn(
        "rounded-sp-sm border bg-sp-card",
        diff.hasGuardrailChanges
          ? "border-sp-warning-text/40"
          : isPendingSelection
            ? "border-sp-accent/50"
            : "border-sp-line",
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-2 px-2.5 py-2">
        <div className="min-w-0 flex-1 space-y-0.5">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-xs font-semibold text-sp-text">
              {t("insarPresets.diff.title")}
            </span>
            {isPendingSelection && (
              <span
                data-testid="insar-preset-pending-badge"
                className="whitespace-nowrap shrink-0 rounded-sp-sm border border-sp-accent/40 bg-sp-accent/10 px-1.5 py-0.5 text-xs font-medium text-sp-accent"
              >
                {t("insarPresets.pendingBadge")}
              </span>
            )}
            <span className="whitespace-nowrap shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary tabular-nums">
              {bandLabel}
            </span>
            {diff.changedCount > 0 ? (
              <span
                data-testid="insar-preset-diff-changed-count"
                className="whitespace-nowrap shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-medium text-sp-text tabular-nums"
              >
                {t("insarPresets.diff.changedCount", { count: diff.changedCount })}
              </span>
            ) : (
              <span
                data-testid="insar-preset-diff-clean"
                className="inline-flex whitespace-nowrap shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-success-bg px-1.5 py-0.5 text-xs font-medium text-sp-success-text"
              >
                <Check className="h-3 w-3 shrink-0" />
                {t("insarPresets.diff.unchangedLabel")}
              </span>
            )}
            {diff.guardrailCount > 0 && (
              <span
                data-testid="insar-preset-diff-guardrail-count"
                className="inline-flex whitespace-nowrap shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-warning-bg px-1.5 py-0.5 text-xs font-medium text-sp-warning-text tabular-nums"
              >
                <AlertTriangle className="h-3 w-3 shrink-0" />
                {t("insarPresets.diff.guardrailCount", { count: diff.guardrailCount })}
              </span>
            )}
          </div>
          <p className="text-xs text-sp-text-muted">
            {t("insarPresets.diff.subtitle", { band: bandDetail })}
          </p>
        </div>

        {!isPendingSelection && (
          <button
            type="button"
            data-testid="insar-preset-diff-toggle"
            aria-expanded={isExpanded}
            onClick={() => setExpanded((prev) => !prev)}
            className="eo-settings-btn-secondary h-7 whitespace-nowrap shrink-0 px-2 text-xs"
          >
            {isExpanded ? (
              <>
                <ChevronUp className="h-3.5 w-3.5 shrink-0" />
                <span>{t("insarPresets.hideDiffBtn")}</span>
              </>
            ) : (
              <>
                <ChevronDown className="h-3.5 w-3.5 shrink-0" />
                <span>{t("insarPresets.previewDiffBtn")}</span>
              </>
            )}
          </button>
        )}
      </div>

      {isExpanded && (
        <div className="border-t border-sp-line px-2.5 pb-2.5 pt-2 space-y-2">
          {diff.changedCount === 0 && diff.guardrailCount === 0 && (
            <div className="flex items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5 text-xs text-sp-text-secondary">
              <Check className="h-3.5 w-3.5 shrink-0 text-sp-success-text" />
              <span>{t("insarPresets.diff.noChanges")}</span>
            </div>
          )}

          {visibleRows.length > 0 && (
            <div className="overflow-x-auto rounded-sp-sm border border-sp-line">
              <table
                data-testid="insar-preset-diff-table"
                className="w-full border-collapse text-left text-xs"
              >
                <thead>
                  <tr className="border-b border-sp-line bg-sp-surface text-xs font-medium text-sp-text-secondary">
                    <th scope="col" className="whitespace-nowrap px-2 py-1.5">
                      {t("insarPresets.diff.colParameter")}
                    </th>
                    <th scope="col" className="whitespace-nowrap px-2 py-1.5">
                      {t("insarPresets.diff.colCurrent")}
                    </th>
                    <th scope="col" className="whitespace-nowrap px-2 py-1.5">
                      {t("insarPresets.diff.colPreset")}
                    </th>
                    <th scope="col" className="px-2 py-1.5">
                      {t("insarPresets.diff.colNote")}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-sp-line">
                  {visibleRows.map((row) => {
                    const isGuardrail = row.severity === "guardrail";
                    const isHardRedline =
                      isGuardrail &&
                      ((isCoseismic && row.parameter === "deramp") ||
                        row.rationaleKey === "tropoHeightCorrGuard");
                    return (
                      <tr
                        key={row.parameter}
                        data-testid={`insar-preset-diff-row-${row.parameter}`}
                        data-severity={row.severity}
                        data-changed={row.changed ? "true" : "false"}
                        className={cn(
                          isHardRedline
                            ? "bg-sp-danger-bg/70 text-sp-danger-text"
                            : isGuardrail
                              ? "bg-sp-warning-bg/70 text-sp-warning-text"
                              : row.changed
                                ? "bg-sp-surface/60 text-sp-text"
                                : "bg-sp-card text-sp-text-secondary",
                        )}
                      >
                        <td className="whitespace-nowrap px-2 py-1.5 align-top font-medium">
                          <span className="inline-flex items-center gap-1">
                            {isGuardrail ? (
                              <ShieldAlert className="h-3.5 w-3.5 shrink-0" />
                            ) : (
                              <Info className="h-3 w-3 shrink-0 opacity-65" />
                            )}
                            <span>{t(PARAM_LABEL_KEYS[row.parameter])}</span>
                          </span>
                        </td>
                        <td className="whitespace-nowrap px-2 py-1.5 align-top font-mono text-xs tabular-nums">
                          {formatLocalizedScalar(row.currentValue, t)}
                        </td>
                        <td className="whitespace-nowrap px-2 py-1.5 align-top font-mono text-xs font-semibold tabular-nums">
                          <span className="inline-flex items-center gap-1">
                            {row.changed && (
                              <ArrowRight className="h-3 w-3 shrink-0 opacity-70" />
                            )}
                            <span>{formatLocalizedScalar(row.presetValue, t)}</span>
                          </span>
                        </td>
                        <td className="px-2 py-1.5 align-top text-xs leading-relaxed">
                          <span
                            className={cn(
                              "mr-1.5 inline-flex whitespace-nowrap rounded-sp-sm border px-1 py-0.25 text-xs font-medium",
                              isHardRedline
                                ? "border-sp-danger-text/30 bg-sp-danger-bg text-sp-danger-text"
                                : isGuardrail
                                  ? "border-sp-warning-text/30 bg-sp-warning-bg text-sp-warning-text"
                                  : "border-sp-line bg-sp-surface text-sp-text-secondary",
                            )}
                          >
                            {isGuardrail
                              ? t("insarPresets.diff.severityGuardrail")
                              : t("insarPresets.diff.severityInfo")}
                          </span>
                          <span>{t(RATIONALE_KEYS[row.rationaleKey], row.rationaleValues)}</span>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2">
            {highlightedRows.length < diff.rows.length ? (
              <button
                type="button"
                data-testid="insar-preset-diff-show-all-btn"
                onClick={() => setShowAllRows((prev) => !prev)}
                className="text-xs font-medium text-sp-accent hover:underline whitespace-nowrap"
              >
                {showAllRows
                  ? t("insarPresets.diff.showChangedOnlyBtn")
                  : t("insarPresets.diff.showAllBtn")}
              </button>
            ) : (
              <span />
            )}

            {(onApply || onCancel) && (
              <div className="flex items-center gap-1.5">
                {onCancel && (
                  <button
                    type="button"
                    data-testid="insar-preset-cancel-preview-btn"
                    onClick={onCancel}
                    className="eo-settings-btn-secondary h-7 whitespace-nowrap shrink-0 px-2.5 text-xs"
                  >
                    {t("insarPresets.cancelPreviewBtn")}
                  </button>
                )}
                {onApply && (
                  <button
                    type="button"
                    data-testid="insar-preset-apply-btn"
                    onClick={onApply}
                    className="eo-settings-btn-primary h-7 whitespace-nowrap shrink-0 px-2.5 text-xs"
                  >
                    {t("insarPresets.applyWithBandBtn", { band: bandLabel })}
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
