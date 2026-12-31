import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Info,
  Loader2,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  isFiniteNumber,
  type InsarTsAuditInvariantsResponse,
  type InsarTsAuditStatus,
  type InsarTsInvariantFlag,
  type InsarTsInvariantSeverity,
  type InsarTsWorkspaceSummaryResponse,
} from "@/lib/insarTsBridge";

const INVARIANT_LABEL_KEYS: Record<
  string,
  {
    title:
      | "panels.hyp3.invSign001Title"
      | "panels.hyp3.invAlias002Title"
      | "panels.hyp3.invCrs003Title"
      | "panels.hyp3.invRef004Title"
      | "panels.hyp3.invEpoch005Title"
      | "panels.hyp3.invOrbit006Title"
      | "panels.hyp3.invBounds007Title";
    desc:
      | "panels.hyp3.invSign001Desc"
      | "panels.hyp3.invAlias002Desc"
      | "panels.hyp3.invCrs003Desc"
      | "panels.hyp3.invRef004Desc"
      | "panels.hyp3.invEpoch005Desc"
      | "panels.hyp3.invOrbit006Desc"
      | "panels.hyp3.invBounds007Desc";
  }
> = {
  "INV-SIGN-001": {
    title: "panels.hyp3.invSign001Title",
    desc: "panels.hyp3.invSign001Desc",
  },
  "INV-ALIAS-002": {
    title: "panels.hyp3.invAlias002Title",
    desc: "panels.hyp3.invAlias002Desc",
  },
  "INV-CRS-003": {
    title: "panels.hyp3.invCrs003Title",
    desc: "panels.hyp3.invCrs003Desc",
  },
  "INV-REF-004": {
    title: "panels.hyp3.invRef004Title",
    desc: "panels.hyp3.invRef004Desc",
  },
  "INV-EPOCH-005": {
    title: "panels.hyp3.invEpoch005Title",
    desc: "panels.hyp3.invEpoch005Desc",
  },
  "INV-ORBIT-006": {
    title: "panels.hyp3.invOrbit006Title",
    desc: "panels.hyp3.invOrbit006Desc",
  },
  "INV-BOUNDS-007": {
    title: "panels.hyp3.invBounds007Title",
    desc: "panels.hyp3.invBounds007Desc",
  },
};

function formatInvariantValue(val: unknown): string {
  if (val === null || val === undefined) return "--";
  if (typeof val === "number") return Number.isFinite(val) ? String(val) : "NaN";
  if (typeof val === "boolean") return val ? "true" : "false";
  if (typeof val === "string") return val;
  try {
    return JSON.stringify(val);
  } catch {
    return String(val);
  }
}

function severityClasses(severity: InsarTsInvariantSeverity | InsarTsAuditStatus): string {
  if (severity === "fail") {
    return "border-sp-danger-strong/40 bg-sp-danger-bg text-sp-danger-text";
  }
  if (severity === "warn") {
    return "border-sp-warning-text/40 bg-sp-warning-bg text-sp-warning-text";
  }
  if (severity === "pass") {
    return "border-sp-success-text/40 bg-sp-success-bg text-sp-success-text";
  }
  return "border-sp-line bg-sp-surface text-sp-text-secondary";
}

function SeverityIcon({
  severity,
  className,
}: {
  severity: InsarTsInvariantSeverity | InsarTsAuditStatus;
  className?: string;
}) {
  if (severity === "fail") return <XCircle className={cn("h-3.5 w-3.5 shrink-0", className)} />;
  if (severity === "warn") {
    return <AlertTriangle className={cn("h-3.5 w-3.5 shrink-0", className)} />;
  }
  if (severity === "pass") {
    return <CheckCircle2 className={cn("h-3.5 w-3.5 shrink-0", className)} />;
  }
  return <Info className={cn("h-3.5 w-3.5 shrink-0", className)} />;
}

export interface InsarInvariantBadgesProps {
  flags: readonly InsarTsInvariantFlag[];
  auditResult?: InsarTsAuditInvariantsResponse | null;
  workspaceSummary?: InsarTsWorkspaceSummaryResponse | null;
  auditLoading?: boolean;
  auditError?: string | null;
  onRunAudit?: () => void;
  className?: string;
}

export function InsarInvariantBadges({
  flags,
  auditResult = null,
  workspaceSummary = null,
  auditLoading = false,
  auditError = null,
  onRunAudit,
  className,
}: InsarInvariantBadgesProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const lastAuditRef = useRef<InsarTsAuditInvariantsResponse | null>(null);
  const hadFailFlagRef = useRef(false);

  // Auto-expand once whenever a new audit result arrives so users can still collapse Hide Details afterwards.
  useEffect(() => {
    if (auditResult !== null && auditResult !== lastAuditRef.current) {
      lastAuditRef.current = auditResult;
      setExpanded(true);
    } else if (auditResult === null) {
      lastAuditRef.current = null;
    }
  }, [auditResult]);

  useEffect(() => {
    const hasFail = flags.some((f) => f.severity === "fail");
    if (hasFail && !hadFailFlagRef.current) {
      setExpanded(true);
    }
    hadFailFlagRef.current = hasFail;
  }, [flags]);

  const hasActionable = flags.some((f) => f.severity === "fail" || f.severity === "warn");
  const showDetails = expanded;
  const auditClean =
    auditResult !== null &&
    auditResult.fail_count === 0 &&
    auditResult.warn_count === 0 &&
    flags.length === 0;

  const severityLabel = (sev: InsarTsInvariantSeverity | InsarTsAuditStatus) => {
    if (sev === "fail") return t("panels.hyp3.tsInvariantSeverityFail");
    if (sev === "warn") return t("panels.hyp3.tsInvariantSeverityWarn");
    if (sev === "pass") return t("panels.hyp3.tsInvariantSeverityPass");
    return t("panels.hyp3.tsInvariantSeverityInfo");
  };

  const formatFilesPresent = (summary: InsarTsWorkspaceSummaryResponse): string => {
    const f = summary.files_present;
    const present = [
      f.velocity_h5 ? "velocity.h5" : null,
      f.timeseries_h5 ? "timeseries.h5" : null,
      f.timeseries_base_h5 ? "timeseries_base.h5" : null,
      f.temporal_coherence_h5 ? "temporalCoherence.h5" : null,
      f.mask_h5 ? "maskTempCoh.h5" : null,
      f.geometry_h5 ? "geometryGeo.h5" : null,
    ].filter((x): x is string => x !== null);
    return present.length > 0 ? present.join(", ") : "--";
  };

  return (
    <div
      data-testid="insar-invariant-badge-bar"
      className={cn(
        "rounded-sp-sm border border-sp-line bg-sp-surface/60 px-2.5 py-2 space-y-2",
        className,
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5 min-w-0">
          <span className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary whitespace-nowrap">
            <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" strokeWidth={1.75} />
            {t("panels.hyp3.tsInvariantBarLabel")}
          </span>

          {flags.length === 0 ? (
            auditError ? (
              <span
                data-testid="insar-invariant-unavailable"
                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2 py-0.5 text-xs font-medium text-sp-danger-text"
              >
                <XCircle className="h-3 w-3 shrink-0" />
                {t("panels.hyp3.tsInvariantUnavailable")}
              </span>
            ) : auditClean ? (
              <span
                data-testid="insar-invariant-all-clean"
                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-success-text/30 bg-sp-success-bg px-2 py-0.5 text-xs font-medium text-sp-success-text"
              >
                <CheckCircle2 className="h-3 w-3 shrink-0" />
                {t("panels.hyp3.tsInvariantAllClean")}
              </span>
            ) : (
              <span
                data-testid="insar-invariant-unchecked"
                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text-muted"
              >
                <Info className="h-3 w-3 shrink-0" />
                {t("panels.hyp3.tsInvariantUnchecked")}
              </span>
            )
          ) : (
            flags.map((flag, idx) => {
              const labelMeta = INVARIANT_LABEL_KEYS[flag.code];
              const title = labelMeta ? t(labelMeta.title) : flag.code;
              return (
                <button
                  key={`${flag.code}-${idx}`}
                  type="button"
                  data-testid={`insar-invariant-badge-${flag.code}`}
                  data-severity={flag.severity}
                  onClick={() => setExpanded(true)}
                  title={flag.message}
                  className={cn(
                    "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-0.5 text-xs font-medium cursor-pointer transition-opacity hover:opacity-90",
                    severityClasses(flag.severity),
                  )}
                >
                  <SeverityIcon severity={flag.severity} className="h-3 w-3" />
                  <span className="font-mono text-xs">{flag.code}</span>
                  <span className="hidden sm:inline">{title}</span>
                </button>
              );
            })
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1.5 shrink-0">
          {(flags.length > 0 || auditResult || workspaceSummary) && (
            <button
              type="button"
              data-testid="insar-invariant-toggle-details-btn"
              onClick={() => setExpanded((prev) => !prev)}
              aria-expanded={showDetails}
              className="eo-settings-btn-secondary h-6 px-2 text-xs"
            >
              {showDetails ? (
                <>
                  <ChevronUp className="h-3 w-3" />
                  <span>{t("panels.hyp3.tsInvariantHideDetails")}</span>
                </>
              ) : (
                <>
                  <ChevronDown className="h-3 w-3" />
                  <span>
                    {t("panels.hyp3.tsInvariantShowDetails", {
                      count: String(auditResult?.checks.length ?? flags.length),
                    })}
                  </span>
                </>
              )}
            </button>
          )}

          {onRunAudit && (
            <button
              type="button"
              data-testid="insar-ts-run-audit-btn"
              disabled={auditLoading}
              onClick={onRunAudit}
              className={cn(
                "eo-settings-btn-secondary h-6 px-2.5 text-xs disabled:opacity-50",
                hasActionable && "border-sp-warning-text/40 text-sp-warning-text",
              )}
            >
              {auditLoading ? (
                <>
                  <Loader2 className="h-3 w-3 animate-spin" />
                  <span>{t("panels.hyp3.tsAuditRunningBtn")}</span>
                </>
              ) : (
                <>
                  <ShieldCheck className="h-3 w-3" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.tsAuditRunBtn")}</span>
                </>
              )}
            </button>
          )}
        </div>
      </div>

      {auditError && (
        <div
          role="alert"
          data-testid="insar-ts-audit-error"
          className="rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
        >
          {auditError}
        </div>
      )}

      {showDetails && (
        <div
          data-testid="insar-invariant-details-panel"
          className="space-y-2 border-t border-sp-line pt-2"
        >
          {workspaceSummary && (
            <div
              data-testid="insar-workspace-summary-card"
              className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2 rounded-sp-sm border border-sp-line bg-sp-card p-2 text-xs"
            >
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryGridLabel")}</div>
                <div className="font-mono tabular-nums text-sp-text">
                  {workspaceSummary.grid.n_rows} × {workspaceSummary.grid.n_cols}
                  {workspaceSummary.grid.crs_epsg != null
                    ? ` · EPSG:${workspaceSummary.grid.crs_epsg}`
                    : ""}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryEpochsLabel")}</div>
                <div className="font-mono tabular-nums text-sp-text">
                  {workspaceSummary.temporal.epoch_count}
                  {isFiniteNumber(workspaceSummary.temporal.span_years)
                    ? ` · ${workspaceSummary.temporal.span_years.toFixed(2)} yr`
                    : ""}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryRefLabel")}</div>
                <div className="font-mono tabular-nums text-sp-text truncate">
                  {workspaceSummary.reference_pixel.row != null &&
                  workspaceSummary.reference_pixel.col != null
                    ? `(${workspaceSummary.reference_pixel.row}, ${workspaceSummary.reference_pixel.col})`
                    : "--"}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">
                  {t("panels.hyp3.tsSummaryValidRatioLabel")}
                </div>
                <div className="font-mono tabular-nums text-sp-text">
                  {(workspaceSummary.velocity_stats_mm_yr.valid_ratio * 100).toFixed(1)}%
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">
                  {t("panels.hyp3.tsSummaryVelRangeLabel")}
                </div>
                <div className="font-mono tabular-nums text-sp-text">
                  {isFiniteNumber(workspaceSummary.velocity_stats_mm_yr.p2) &&
                  isFiniteNumber(workspaceSummary.velocity_stats_mm_yr.p98)
                    ? `${workspaceSummary.velocity_stats_mm_yr.p2.toFixed(1)} .. ${workspaceSummary.velocity_stats_mm_yr.p98.toFixed(1)}`
                    : "--"}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryCohP50Label")}</div>
                <div className="font-mono tabular-nums text-sp-text">
                  {isFiniteNumber(workspaceSummary.temporal_coherence_stats.p50)
                    ? workspaceSummary.temporal_coherence_stats.p50.toFixed(3)
                    : "--"}
                </div>
              </div>
              <div className="col-span-2 sm:col-span-3 lg:col-span-6 text-sp-text-muted truncate">
                {t("panels.hyp3.tsSummaryFilesLabel")}:{" "}
                <span className="font-mono text-sp-text-secondary">
                  {formatFilesPresent(workspaceSummary)}
                </span>
              </div>
            </div>
          )}

          {auditResult ? (
            <div data-testid="insar-audit-checklist" className="space-y-1.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-sp-text">{t("panels.hyp3.tsAuditTitle")}</span>
                <span
                  data-testid="insar-audit-summary-counts"
                  className={cn(
                    "rounded-sp-sm border px-2 py-0.5 font-mono text-xs tabular-nums",
                    severityClasses(auditResult.overall_status),
                  )}
                >
                  {t("panels.hyp3.tsAuditSummaryLabel", {
                    pass: String(auditResult.pass_count),
                    info: String(auditResult.info_count),
                    warn: String(auditResult.warn_count),
                    fail: String(auditResult.fail_count),
                  })}
                </span>
              </div>
              <ul className="space-y-1">
                {auditResult.checks.map((chk) => {
                  const labelMeta = INVARIANT_LABEL_KEYS[chk.code];
                  return (
                    <li
                      key={chk.code}
                      data-testid={`insar-audit-check-${chk.code}`}
                      data-status={chk.status}
                      className={cn(
                        "rounded-sp-sm border px-2.5 py-1.5 text-xs space-y-0.5",
                        severityClasses(chk.status),
                      )}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 font-medium">
                          <SeverityIcon severity={chk.status} />
                          <span className="font-mono text-xs">{chk.code}</span>
                          <span>{labelMeta ? t(labelMeta.title) : chk.name}</span>
                        </span>
                        <span className="font-mono text-xs uppercase">
                          {severityLabel(chk.status)}
                        </span>
                      </div>
                      <p className="opacity-90">
                        {chk.message || (labelMeta ? t(labelMeta.desc) : "")}
                      </p>
                      {(chk.measured_value !== undefined || chk.threshold !== undefined) && (
                        <div className="flex flex-wrap gap-x-4 gap-y-0.5 font-mono text-xs opacity-85">
                          {chk.measured_value !== undefined && (
                            <span>
                              {t("panels.hyp3.tsInvariantMeasuredLabel")}:{" "}
                              {formatInvariantValue(chk.measured_value)}
                            </span>
                          )}
                          {chk.threshold !== undefined && (
                            <span>
                              {t("panels.hyp3.tsInvariantThresholdLabel")}:{" "}
                              {formatInvariantValue(chk.threshold)}
                            </span>
                          )}
                        </div>
                      )}
                      {chk.remediation && (
                        <div className="text-xs font-medium">
                          {t("panels.hyp3.tsInvariantRemediationLabel")}: {chk.remediation}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          ) : (
            <ul className="space-y-1">
              {flags.map((flag, idx) => {
                const labelMeta = INVARIANT_LABEL_KEYS[flag.code];
                return (
                  <li
                    key={`${flag.code}-detail-${idx}`}
                    data-testid={`insar-invariant-detail-${flag.code}`}
                    className={cn(
                      "rounded-sp-sm border px-2.5 py-1.5 text-xs space-y-0.5",
                      severityClasses(flag.severity),
                    )}
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 font-medium">
                        <SeverityIcon severity={flag.severity} />
                        <span className="font-mono text-xs">{flag.code}</span>
                        <span>{labelMeta ? t(labelMeta.title) : flag.code}</span>
                      </span>
                      <span className="font-mono text-xs uppercase">
                        {severityLabel(flag.severity)}
                      </span>
                    </div>
                    <p className="opacity-90">{flag.message}</p>
                    {(flag.measured_value !== undefined || flag.threshold !== undefined) && (
                      <div className="flex flex-wrap gap-x-4 gap-y-0.5 font-mono text-xs opacity-85">
                        {flag.measured_value !== undefined && (
                          <span>
                            {t("panels.hyp3.tsInvariantMeasuredLabel")}:{" "}
                            {formatInvariantValue(flag.measured_value)}
                          </span>
                        )}
                        {flag.threshold !== undefined && (
                          <span>
                            {t("panels.hyp3.tsInvariantThresholdLabel")}:{" "}
                            {formatInvariantValue(flag.threshold)}
                          </span>
                        )}
                      </div>
                    )}
                    {flag.remediation && (
                      <div className="text-xs font-medium">
                        {t("panels.hyp3.tsInvariantRemediationLabel")}: {flag.remediation}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
