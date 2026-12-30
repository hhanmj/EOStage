import { useState } from "react";
import { AlertTriangle, Check, ChevronRight, Info, X } from "lucide-react";
import { translate, useI18n, type Locale } from "@/i18n";
import { cn } from "@/lib/utils";
import type { InsarModeQualityReason, InsarModeQualityVerdict, InsarModeQualityStatus } from "@/shell/api/insarMintpy";
import { InsarAssistantTrigger } from "./InsarAssistantTrigger";

type Translate = ReturnType<typeof useI18n>["t"];

function detailNumber(reason: InsarModeQualityReason, key: string, digits = 3): string {
    const value = reason[key];
    return typeof value === "number" && Number.isFinite(value) ? value.toFixed(digits) : "—";
}

function detailPercent(reason: InsarModeQualityReason, key: string): string {
    const value = reason[key];
    return typeof value === "number" && Number.isFinite(value) ? `${(value * 100).toFixed(1)}%` : "—";
}

function localizeReason(reason: InsarModeQualityReason, t: Translate): string {
    switch (reason.code) {
        case "STABLE_RMS_SEVERE_DEGRADATION":
        case "STABLE_RMS_P95_SEVERE_DEGRADATION":
            return t("panels.hyp3.inversionQualityReasonStableSevere", { ratio: detailNumber(reason, "ratio", 2) });
        case "STABLE_RMS_MEDIAN_WORSE":
        case "STABLE_RMS_P95_WORSE":
            return t("panels.hyp3.inversionQualityReasonStableWorse", { ratio: detailNumber(reason, "ratio") });
        case "STABLE_REGION_INSUFFICIENT":
            return t("panels.hyp3.inversionQualityReasonStableInsufficient", {
                count: detailNumber(reason, "pixel_count", 0),
                minimum: detailNumber(reason, "minimum_required", 0),
            });
        case "DEM_CORRELATION_SEVERE_INCREASE":
            return t("panels.hyp3.inversionQualityReasonDemSevere", {
                delta: detailNumber(reason, "magnitude_delta"),
                correlation: detailNumber(reason, "corrected_abs"),
            });
        case "DEM_CORRELATION_INCREASE":
            return t("panels.hyp3.inversionQualityReasonDemIncrease", {
                delta: detailNumber(reason, "magnitude_delta"),
                correlation: detailNumber(reason, "corrected_abs"),
            });
        case "DEM_CORRELATION_UNAVAILABLE":
        case "DEM_CORRELATION_CHANGE_UNAVAILABLE":
            return t("panels.hyp3.inversionQualityReasonDemUnavailable");
        case "VALID_PIXEL_RETENTION_UNAVAILABLE":
        case "VALID_MASK_UNAVAILABLE":
            return t("panels.hyp3.inversionQualityReasonValidUnavailable");
        case "VALID_PIXEL_SIGNAL_SEVERE_CHANGE":
            return t("panels.hyp3.inversionQualityReasonValidSevere", { ratio: detailPercent(reason, "ratio") });
        case "VALID_PIXEL_RETENTION_OUT_OF_RANGE":
            return t("panels.hyp3.inversionQualityReasonValidRange", { ratio: detailPercent(reason, "ratio") });
        case "SIGNAL_RETENTION_UNVERIFIED":
            return t("panels.hyp3.inversionQualityReasonSignalUnverified");
        case "HIGH_SIGNAL_PAIRED_SAMPLE_INSUFFICIENT":
        case "HIGH_SIGNAL_SAMPLE_INSUFFICIENT":
            return t("panels.hyp3.inversionQualityReasonSignalInsufficient", {
                count: detailNumber(reason, "pixel_count", 0),
                minimum: detailNumber(reason, "minimum_required", 0),
            });
        case "HIGH_SIGNAL_RETENTION_UNAVAILABLE":
            return t("panels.hyp3.inversionQualityReasonSignalUnavailable");
        case "HIGH_SIGNAL_SEVERE_CHANGE":
            return t("panels.hyp3.inversionQualityReasonSignalSevere", { ratio: detailPercent(reason, "ratio") });
        case "HIGH_SIGNAL_RETENTION_OUT_OF_RANGE":
            return t("panels.hyp3.inversionQualityReasonSignalRange", { ratio: detailPercent(reason, "ratio") });
        case "HIGH_SIGNAL_FIELD_CORRELATION_UNAVAILABLE":
            return t("panels.hyp3.inversionQualityReasonSignalCorrelationUnavailable");
        case "HIGH_SIGNAL_FIELD_DECORRELATED":
            return t("panels.hyp3.inversionQualityReasonSignalCorrelationLow", {
                correlation: detailNumber(reason, "correlation"),
            });
        case "INVALID_BASE_MODE":
        case "CORRECTED_MODE_NOT_DISTINCT":
        case "CORRECTED_MODE_INPUT_MISMATCH":
        case "CORRECTED_MODE_PROVENANCE_MISMATCH":
        case "BASE_MODE_PROVENANCE_MISMATCH":
        case "BASE_MODE_PROVENANCE_MISSING":
        case "CORRECTED_MODE_PROVENANCE_MISSING":
            return t("panels.hyp3.inversionQualityReasonModeContract");
        case "QUALITY_MASK_COUNT_MISMATCH":
            return t("panels.hyp3.inversionQualityReasonCountMismatch");
        case "QUALITY_COMPARISON_INPUT_MISSING":
            return t("panels.hyp3.inversionQualityReasonInputMissing");
        default:
            return t("panels.hyp3.inversionQualityReasonEvaluationFailed", { code: reason.code });
    }
}

export function localizeInsarModeQualityReason(reason: InsarModeQualityReason, locale: Locale): string {
    return localizeReason(reason, (key, values) => translate(locale, key, values));
}

function qualityTone(status: InsarModeQualityStatus): string {
  if (status === "PASS") return "border-sp-success-text/40 bg-sp-success-bg text-sp-success-text";
  if (status === "FAIL") return "border-sp-danger-text/40 bg-sp-danger-bg text-sp-danger-text";
  return "border-sp-warning-text/40 bg-sp-warning-bg text-sp-warning-text";
}

function formatNumber(value: number | null | undefined, digits = 2): string {
  return typeof value === "number" && Number.isFinite(value) ? value.toFixed(digits) : "—";
}

function formatPixelCount(value: number | null | undefined): string {
  return typeof value === "number" && Number.isFinite(value)
    ? value.toLocaleString("en-US")
    : "—";
}

function formatPercent(value: number | null | undefined): string {
  return typeof value === "number" && Number.isFinite(value) ? `${(value * 100).toFixed(1)}%` : "—";
}

function formatCorrectionModeToken(mode: string | null | undefined, t: Translate): string {
  const normalized = (mode ?? "").trim().toLowerCase();
  if (!normalized || normalized === "no" || normalized === "none" || normalized === "off") {
    return t("panels.hyp3.inversionModeDisabledLabel");
  }
  if (normalized === "pyaps" || normalized === "era5") return "PyAPS";
  if (normalized === "opera") return "OPERA";
  if (normalized === "gacos") return "GACOS";
  if (normalized === "height_correlation") return t("panels.hyp3.inversionTropoHeightCorrelation");
  if (normalized === "linear") return t("panels.hyp3.inversionDerampLinear");
  if (normalized === "quadratic") return t("panels.hyp3.inversionDerampQuadratic");
  return mode ?? "";
}

function formatCorrectionModeComparison(
  baseMode: string | null | undefined,
  correctedMode: string | null | undefined,
  t: Translate,
): string {
  const normBase = (baseMode ?? "").trim().toLowerCase();
  const normCorr = (correctedMode ?? "").trim().toLowerCase();
  const isDisabled = (m: string) => !m || m === "no" || m === "none" || m === "off";
  if (isDisabled(normBase) && isDisabled(normCorr)) {
    return t("panels.hyp3.inversionModeQualityUnchanged");
  }
  return `${formatCorrectionModeToken(baseMode, t)} → ${formatCorrectionModeToken(correctedMode, t)}`;
}

export interface InsarModeQualityCardProps {
  verdict: InsarModeQualityVerdict | null;
  onInterpretResults?: () => void;
  variant?: "card" | "flat";
  compact?: boolean;
  spatialRms?: { before: number; after: number } | null;
}

export function InsarModeQualityCard({
  verdict,
  onInterpretResults,
  variant = "card",
  compact = false,
  spatialRms = null,
}: InsarModeQualityCardProps) {
  const { t } = useI18n();
  const [showReasons, setShowReasons] = useState(false);
  if (!verdict) return null;

  const stable = verdict.metrics.stable_rms;
  const dem = verdict.metrics.dem_correlation;
  const valid = verdict.metrics.valid_pixels;
  const signal = verdict.metrics.high_signal_retention;
  const StatusIcon = verdict.status === "PASS" ? Check : verdict.status === "FAIL" ? X : AlertTriangle;
  const isUnverifiedRoiOnly =
    verdict.status === "RISK" &&
    verdict.reasons.length > 0 &&
    verdict.reasons.every((r) => r.code === "SIGNAL_RETENTION_UNVERIFIED") &&
    typeof valid?.retention_ratio === "number" &&
    Number.isFinite(valid.retention_ratio) &&
    valid.retention_ratio >= 0.8 &&
    typeof stable?.median_ratio === "number" &&
    Number.isFinite(stable.median_ratio) &&
    stable.median_ratio <= 1.1 &&
    typeof stable?.p95_ratio === "number" &&
    Number.isFinite(stable.p95_ratio) &&
    stable.p95_ratio <= 1.1;
  const badgeTone = isUnverifiedRoiOnly
    ? "border-sp-line bg-sp-card text-sp-text-secondary"
    : qualityTone(verdict.status);
  const BadgeIcon = isUnverifiedRoiOnly ? Info : StatusIcon;
  const badgeText = isUnverifiedRoiOnly
    ? t("panels.insarWorkbench.modeQualityPassedUnverifiedRoi")
    : `${t("panels.hyp3.inversionModeQualityLabel")} ${verdict.status}`;

  if (variant === "flat") {
    return (
      <section
        data-testid="insar-mode-quality-card"
        data-status={verdict.status}
        aria-label={t("panels.hyp3.inversionModeQualityTitle")}
        className="space-y-2.5"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <span
              role="status"
              data-testid="insar-mode-quality-badge"
              className={cn(
                "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-0.5 text-xs font-semibold tabular-nums whitespace-nowrap",
                badgeTone,
              )}
            >
              <BadgeIcon className="h-3.5 w-3.5" strokeWidth={2} />
              {badgeText}
            </span>
            <span className="truncate text-xs text-sp-text-muted" title={verdict.mode}>
              {formatCorrectionModeComparison(verdict.base_mode, verdict.corrected_mode, t)}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {onInterpretResults && (
              <InsarAssistantTrigger
                scenario="interpret_result"
                onTrigger={onInterpretResults}
              />
            )}
            {verdict.reasons.length > 0 && (
              <button
                type="button"
                data-testid="insar-mode-quality-reasons-toggle"
                aria-expanded={showReasons}
                onClick={() => setShowReasons((prev) => !prev)}
                className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer whitespace-nowrap shrink-0"
              >
                {t("panels.hyp3.inversionModeQualityReasons", { count: String(verdict.reasons.length) })}
                <ChevronRight className={cn("h-3.5 w-3.5 transition-transform", showReasons && "rotate-90")} />
              </button>
            )}
          </div>
        </div>

        {!compact && (
          <dl className="divide-y divide-sp-divider/60 text-xs tabular-nums">
            {spatialRms && (
              <div
                data-testid="insar-step04-spatial-rms"
                className="flex items-baseline justify-between gap-3 py-1.5"
              >
                <dt className="text-sp-text-muted shrink-0">
                  {t("panels.hyp3.pipelineInspectorRmsDeltaLabel")}
                </dt>
                <dd className="whitespace-nowrap font-mono text-xs text-sp-text text-right">
                  {spatialRms.before.toFixed(2)} → {spatialRms.after.toFixed(2)} mm
                </dd>
              </div>
            )}
            <div
              data-testid="insar-step04-stable-rms"
              className="flex items-baseline justify-between gap-3 py-1.5"
            >
              <dt className="text-sp-text-muted shrink-0">
                {t("panels.hyp3.inversionModeQualityStableRms")}
              </dt>
              <dd
                className="whitespace-nowrap font-mono text-xs text-sp-text text-right"
                title={`P95 ${formatNumber(stable?.no_p95_mm)} → ${formatNumber(stable?.corrected_p95_mm)} mm`}
              >
                {formatNumber(stable?.no_median_mm)} → {formatNumber(stable?.corrected_median_mm)} mm
              </dd>
            </div>
            <div className="flex items-baseline justify-between gap-3 py-1.5">
              <dt className="text-sp-text-muted shrink-0">
                {t("panels.hyp3.inversionModeQualityDem")}
              </dt>
              <dd className="whitespace-nowrap font-mono text-xs text-sp-text text-right">
                {formatNumber(dem?.no, 3)} → {formatNumber(dem?.corrected, 3)}
              </dd>
            </div>
            <div className="flex items-baseline justify-between gap-3 py-1.5">
              <dt className="text-sp-text-muted shrink-0">
                {t("panels.hyp3.inversionModeQualitySignal")}
              </dt>
              <dd className="whitespace-nowrap font-mono text-xs text-sp-text text-right">
                {signal?.verification_status !== "VERIFIED"
                  ? t("panels.hyp3.inversionModeQualitySignalUnverified")
                  : formatPercent(signal?.retention_ratio)}
              </dd>
            </div>
            <div className="flex items-baseline justify-between gap-3 py-1.5">
              <dt className="text-sp-text-muted shrink-0">
                {t("panels.hyp3.inversionModeQualityValid")}
              </dt>
              <dd className="whitespace-nowrap font-mono text-xs text-sp-text text-right">
                {formatPixelCount(valid?.no)} → {formatPixelCount(valid?.corrected)} ({formatPercent(valid?.retention_ratio)})
              </dd>
            </div>
          </dl>
        )}

        {showReasons && verdict.reasons.length > 0 && (
          <div
            data-testid="insar-mode-quality-reasons"
            className="space-y-1.5 border-t border-sp-divider pt-2 text-xs text-sp-text-secondary"
          >
            <p className="text-xs text-sp-text-muted leading-relaxed">
              {t("panels.hyp3.inversionModeQualitySuccessNotice")}
            </p>
            <ul className="space-y-1">
              {verdict.reasons.map((reason, index) => (
                <li key={`${reason.code}-${index}`} className="flex gap-1.5">
                  <span className="shrink-0 font-mono font-semibold text-sp-text-muted">{reason.severity}</span>
                  <span>{localizeReason(reason, t)}</span>
                </li>
              ))}
            </ul>
          </div>
        )}
      </section>
    );
  }

  return (
    <section
      data-testid="insar-mode-quality-card"
      data-status={verdict.status}
      aria-label={t("panels.hyp3.inversionModeQualityTitle")}
      className="rounded-sp-sm border border-sp-line bg-sp-surface p-2.5 space-y-2"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span
            role="status"
            data-testid="insar-mode-quality-badge"
            className={cn(
              "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-1 text-xs font-semibold tabular-nums",
              badgeTone,
            )}
          >
            <BadgeIcon className="h-3.5 w-3.5" strokeWidth={2} />
            {badgeText}
          </span>
          <span className="truncate text-xs text-sp-text-muted" title={verdict.mode}>
            {formatCorrectionModeComparison(verdict.base_mode, verdict.corrected_mode, t)}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {onInterpretResults && (
            <InsarAssistantTrigger
              scenario="interpret_result"
              onTrigger={onInterpretResults}
            />
          )}
          {verdict.reasons.length > 0 && (
            <button
              type="button"
              data-testid="insar-mode-quality-reasons-toggle"
              aria-expanded={showReasons}
              onClick={() => setShowReasons((prev) => !prev)}
              className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              {t("panels.hyp3.inversionModeQualityReasons", { count: String(verdict.reasons.length) })}
              <ChevronRight className={cn("h-3.5 w-3.5 transition-transform", showReasons && "rotate-90")} />
            </button>
          )}
        </div>
      </div>

      <p className="text-xs text-sp-text-secondary">
        {t("panels.hyp3.inversionModeQualitySuccessNotice")}
      </p>

      <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-xs tabular-nums xl:grid-cols-4">
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualityStableRms")}</dt>
          <dd className="whitespace-nowrap font-mono text-sp-text" title={`P95 ${formatNumber(stable?.no_p95_mm)} → ${formatNumber(stable?.corrected_p95_mm)} mm`}>
            {formatNumber(stable?.no_median_mm)} → {formatNumber(stable?.corrected_median_mm)} mm
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualityDem")}</dt>
          <dd className="whitespace-nowrap font-mono text-sp-text">
            {formatNumber(dem?.no, 3)} → {formatNumber(dem?.corrected, 3)}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualitySignal")}</dt>
          <dd className="whitespace-nowrap font-mono text-sp-text">
            {signal?.verification_status !== "VERIFIED"
              ? t("panels.hyp3.inversionModeQualitySignalUnverified")
              : formatPercent(signal?.retention_ratio)}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualityValid")}</dt>
          <dd className="whitespace-nowrap font-mono text-sp-text">
            {formatPixelCount(valid?.no)} → {formatPixelCount(valid?.corrected)} ({formatPercent(valid?.retention_ratio)})
          </dd>
        </div>
      </dl>

      {showReasons && verdict.reasons.length > 0 && (
        <ul data-testid="insar-mode-quality-reasons" className="space-y-1 border-t border-sp-line pt-2 text-xs text-sp-text-secondary">
          {verdict.reasons.map((reason, index) => (
            <li key={`${reason.code}-${index}`} className="flex gap-1.5">
              <span className="shrink-0 font-mono font-semibold text-sp-text-muted">{reason.severity}</span>
              <span>{localizeReason(reason, t)}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
