import { useState } from "react";
import { AlertTriangle, Check, ChevronRight, X } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import type { InsarModeQualityVerdict, InsarModeQualityStatus } from "@/shell/api/insarMintpy";

function qualityTone(status: InsarModeQualityStatus): string {
  if (status === "PASS") return "border-sp-success-text/40 bg-sp-success-bg text-sp-success-text";
  if (status === "FAIL") return "border-sp-danger-text/40 bg-sp-danger-bg text-sp-danger-text";
  return "border-sp-warning-text/40 bg-sp-warning-bg text-sp-warning-text";
}

function formatNumber(value: number | null | undefined, digits = 2): string {
  return typeof value === "number" && Number.isFinite(value) ? value.toFixed(digits) : "—";
}

function formatPercent(value: number | null | undefined): string {
  return typeof value === "number" && Number.isFinite(value) ? `${(value * 100).toFixed(1)}%` : "—";
}

export function InsarModeQualityCard({ verdict }: { verdict: InsarModeQualityVerdict | null }) {
  const { t } = useI18n();
  const [showReasons, setShowReasons] = useState(false);
  if (!verdict) return null;

  const stable = verdict.metrics.stable_rms;
  const dem = verdict.metrics.dem_correlation;
  const valid = verdict.metrics.valid_pixels;
  const signal = verdict.metrics.high_signal_retention;
  const StatusIcon = verdict.status === "PASS" ? Check : verdict.status === "FAIL" ? X : AlertTriangle;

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
              qualityTone(verdict.status),
            )}
          >
            <StatusIcon className="h-3.5 w-3.5" strokeWidth={2} />
            {t("panels.hyp3.inversionModeQualityLabel")} {verdict.status}
          </span>
          <span className="truncate font-mono text-xs text-sp-text-muted" title={verdict.mode}>
            {verdict.mode}
          </span>
        </div>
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

      <dl className="grid grid-cols-2 gap-x-3 gap-y-1 text-xs tabular-nums lg:grid-cols-4">
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualityStableRms")}</dt>
          <dd className="truncate font-mono text-sp-text" title={`P95 ${formatNumber(stable?.no_p95_mm)} → ${formatNumber(stable?.corrected_p95_mm)} mm`}>
            {formatNumber(stable?.no_median_mm)} → {formatNumber(stable?.corrected_median_mm)} mm
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualityDem")}</dt>
          <dd className="truncate font-mono text-sp-text">
            {formatNumber(dem?.no, 3)} → {formatNumber(dem?.corrected, 3)}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualitySignal")}</dt>
          <dd className="truncate font-mono text-sp-text">{formatPercent(signal?.retention_ratio)}</dd>
        </div>
        <div className="min-w-0">
          <dt className="text-sp-text-muted">{t("panels.hyp3.inversionModeQualityValid")}</dt>
          <dd className="truncate font-mono text-sp-text">
            {valid?.no ?? "—"} → {valid?.corrected ?? "—"} ({formatPercent(valid?.retention_ratio)})
          </dd>
        </div>
      </dl>

      {showReasons && verdict.reasons.length > 0 && (
        <ul data-testid="insar-mode-quality-reasons" className="space-y-1 border-t border-sp-line pt-2 text-xs text-sp-text-secondary">
          {verdict.reasons.map((reason, index) => (
            <li key={`${reason.code}-${index}`} className="flex gap-1.5">
              <span className="shrink-0 font-mono font-semibold text-sp-text-muted">{reason.severity}</span>
              <span>{reason.message}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
