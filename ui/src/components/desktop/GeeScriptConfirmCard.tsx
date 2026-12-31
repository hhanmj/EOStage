import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Code2,
  Columns2,
  Download,
  Layers,
  Loader2,
  Play,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { useI18n, type MessageKey, type MessageValues } from "@/i18n";
import {
  geeArtifactGet,
  geeChunkedDownload,
  geeScriptExecute,
  geeScriptPreview,
  pushGeeArtifactToMap,
  type GeeArtifactRecord,
  type GeeDataLayerRecord,
  type GeeHealingEvent,
  type GeeScriptReviewFinding,
  type GeeTimeSeriesWindow,
} from "@/lib/geeCloudSuiteClient";

function extractDataLayerRecord(raw: unknown): GeeDataLayerRecord | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const rec = raw as Partial<GeeDataLayerRecord>;
  if (typeof rec.dataset_id !== "string" || rec.dataset_id.trim().length === 0) {
    return null;
  }
  return rec as GeeDataLayerRecord;
}

function formatProvenanceTimeRange(
  rawTimeRange: GeeDataLayerRecord["time_range"] | string | undefined,
  t: TranslateFn
): string {
  if (typeof rawTimeRange === "string") {
    return rawTimeRange.trim() || t("agent.gee.provenanceTimeless");
  }
  if (!rawTimeRange || typeof rawTimeRange !== "object") {
    return t("agent.gee.provenanceTimeless");
  }
  if (rawTimeRange.is_timeless) {
    return t("agent.gee.provenanceTimeless");
  }
  const start = typeof rawTimeRange.start_date === "string" ? rawTimeRange.start_date.trim() : "";
  const end = typeof rawTimeRange.end_date === "string" ? rawTimeRange.end_date.trim() : "";
  if (start && end) {
    return `${start}..${end}`;
  }
  return start || end || t("agent.gee.provenanceTimeless");
}

function renderProvenanceStrip(
  rawRecord: unknown,
  t: TranslateFn
): React.ReactNode {
  const record = extractDataLayerRecord(rawRecord);
  if (!record) {
    return null;
  }
  const sourceLabel =
    record.dataset_source === "official"
      ? t("agent.gee.provenanceSourceOfficial")
      : record.dataset_source === "community"
        ? t("agent.gee.provenanceSourceCommunity")
        : t("agent.gee.provenanceSourceUnknown");
  const scaleValue = record.analysis_scale_m ?? record.native_scale_m;
  const timeLabel = formatProvenanceTimeRange(record.time_range, t);

  return (
    <div
      data-testid="gee-provenance-strip"
      className="rounded-sp-md border border-sp-line bg-sp-surface-muted px-3 py-2 flex flex-col gap-1 text-xs text-sp-text-secondary"
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-semibold text-sp-text">{t("agent.gee.provenanceHeading")}</span>
        <span
          className={
            record.dataset_source === "community"
              ? "rounded-sp-sm bg-sp-warning-bg text-sp-warning-text px-2 py-0"
              : "rounded-sp-sm bg-sp-surface border border-sp-line text-sp-text-secondary px-2 py-0"
          }
        >
          {sourceLabel}
        </span>
        {record.deprecated && (
          <span className="rounded-sp-sm bg-sp-danger-bg text-sp-danger-text px-2 py-0">
            {t("mapWorkbench.gee.deprecatedBadge")}
          </span>
        )}
        <span className="font-mono text-sp-text truncate">{record.dataset_id}</span>
      </div>
      <div className="flex flex-wrap items-center gap-2 text-sp-text-muted">
        {typeof scaleValue === "number" && scaleValue > 0 && (
          <span>{t("agent.gee.provenanceScale", { scale: String(scaleValue) })}</span>
        )}
        <span>· {timeLabel}</span>
        {record.temporal_reducer && <span>· {record.temporal_reducer}</span>}
        {record.qa_mask_method && <span>· {record.qa_mask_method}</span>}
        {record.verification_status && (
          <span className="font-mono">· {record.verification_status}</span>
        )}
      </div>
    </div>
  );
}

function formatHealingEventLabel(ev: GeeHealingEvent, t: TranslateFn): string {
  const d = ev.detail ?? {};
  switch (ev.action) {
    case "escalate_tile_scale":
      return t("agent.gee.healingTileScale", { to: String(d.to ?? "?") });
    case "relax_cloud_threshold":
      return t("agent.gee.healingCloudRelax", { to: String(d.to ?? "?") });
    case "expand_date_window":
      return t("agent.gee.healingWindowExpand", { days: String(d.delta_days ?? "?") });
    case "spatial_chunked_reduce":
      return t("agent.gee.healingQuadtree");
    case "throttle_concurrency":
      return t("agent.gee.healingThrottle", { to: String(d.to ?? "?") });
    case "script_whitelist_retry":
      return t("agent.gee.healingScriptRetry", { to: String(d.to ?? "?") });
    case "empty_exhausted_suggestion":
      return t("agent.gee.healingEmptyExhausted");
    default:
      return ev.action;
  }
}

function renderHealingAndEecuStrip(
  healingLogRaw: unknown,
  estimatedEecuRaw: unknown,
  t: TranslateFn
): React.ReactNode {
  const healingLog: GeeHealingEvent[] = Array.isArray(healingLogRaw)
    ? healingLogRaw.filter(
        (ev): ev is GeeHealingEvent =>
          Boolean(ev && typeof ev === "object" && typeof (ev as GeeHealingEvent).action === "string")
      )
    : [];
  const eecu =
    typeof estimatedEecuRaw === "number" && Number.isFinite(estimatedEecuRaw) && estimatedEecuRaw > 0
      ? estimatedEecuRaw
      : null;
  if (healingLog.length === 0 && eecu === null) {
    return null;
  }
  return (
    <div
      data-testid="gee-healing-strip"
      className="rounded-sp-md border border-sp-line bg-sp-surface-muted px-3 py-2 flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary"
    >
      {eecu !== null && (
        <span
          data-testid="gee-eecu-badge"
          className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0 font-mono text-xs text-sp-text"
        >
          {t("agent.gee.eecuEstimateBadge", { seconds: eecu.toFixed(2) })}
        </span>
      )}
      {healingLog.length > 0 && (
        <>
          <span className="font-semibold text-sp-text">
            {t("agent.gee.healingHeading", { count: healingLog.length })}
          </span>
          {healingLog.map((ev, idx) => (
            <span
              key={`${ev.action}-${idx}`}
              className="rounded-sp-sm bg-sp-warning-bg text-sp-warning-text px-2 py-0 text-xs"
            >
              {formatHealingEventLabel(ev, t)}
            </span>
          ))}
        </>
      )}
    </div>
  );
}
import { formatBytes } from "@/shell/api/agentStreamLogic";
import type { MapWorkspaceId } from "@/lib/mapLayers/unifiedTypes";

export interface GeeOpenInCodeRunnerPayload {
  scriptId?: string | null;
  title: string;
  code: string;
  language: "python" | "javascript";
  bbox?: [number, number, number, number] | null;
  scaleM?: number | null;
  projectId?: string | null;
  approvalId?: string | null;
}

export interface GeeStreamCardProps {
  toolId: string;
  toolArgs?: Record<string, any>;
  summary: Record<string, any>;
  scriptPreview?: string | null;
  sessionId?: string | null;
  /** Originating stream event seq used for turn-truncation rollback + artifact registration. */
  eventSeq?: number | null;
  runId?: string | null;
  mapWorkspaceId?: MapWorkspaceId;
  onViewOnMap?: () => void;
  onOpenInCodeRunner?: (payload: GeeOpenInCodeRunnerPayload) => void;
}

type TranslateFn = (key: MessageKey, values?: MessageValues) => string;

function extractWindowMean(pt: GeeTimeSeriesWindow): number | null {
  if (typeof pt?.mean === "number" && Number.isFinite(pt.mean)) {
    return pt.mean;
  }
  if (typeof pt?.stats?.mean === "number" && Number.isFinite(pt.stats.mean)) {
    return pt.stats.mean;
  }
  return null;
}

function renderTimeSeriesTable(series: GeeTimeSeriesWindow[], unit: string, t: TranslateFn) {
  if (!Array.isArray(series) || series.length === 0) {
    return <div className="text-xs text-sp-text-muted">{t("agent.gee.tsEmpty")}</div>;
  }

  const validMeans = series
    .map(extractWindowMean)
    .filter((v): v is number => v !== null);
  const minVal = validMeans.length > 0 ? Math.min(...validMeans) : 0;
  const maxVal = validMeans.length > 0 ? Math.max(...validMeans) : 1;
  const span = maxVal - minVal;

  return (
    <div
      data-testid="gee-time-series-table"
      className="flex flex-col gap-2 rounded-sp-md border border-sp-line bg-sp-surface-muted p-3"
    >
      <div className="flex items-center justify-between text-xs text-sp-text-secondary font-semibold pb-1 border-b border-sp-divider">
        <span>{t("agent.gee.tsHeading", { count: series.length })}</span>
        {unit && <span className="font-mono text-sp-text-muted">{unit}</span>}
      </div>
      <div className="flex flex-col gap-2">
        {series.map((pt, idx) => {
          const mean = extractWindowMean(pt);
          const barPct =
            mean === null
              ? 0
              : span > 1e-6
              ? Math.max(8, Math.min(100, Math.round(((mean - minVal) / span) * 92 + 8)))
              : 65;
          const sceneCount = typeof pt.scene_count === "number" ? pt.scene_count : 0;

          return (
            <div
              key={`${pt.window_start}-${pt.window_end}-${idx}`}
              data-testid={`gee-time-series-row-${idx}`}
              className="grid grid-cols-[minmax(148px,auto)_56px_1fr_auto] items-center gap-2 text-xs"
            >
              <span className="font-mono text-sp-text truncate">
                {pt.window_start} ~ {pt.window_end}
              </span>
              <span className="font-mono text-sp-text-muted text-right">
                {t("agent.gee.tsSceneCount", { count: sceneCount })}
              </span>
              <div className="h-2 w-full rounded-full bg-sp-surface border border-sp-line overflow-hidden">
                {mean !== null && (
                  <div
                    data-testid={`gee-time-series-bar-${idx}`}
                    className="h-full rounded-full bg-sp-accent"
                    style={{ width: `${barPct}%` }}
                  />
                )}
              </div>
              <span className="font-mono text-sp-text font-semibold text-right min-w-[64px]">
                {mean !== null ? mean.toFixed(4) : t("agent.gee.tsNoImage")}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function renderStatsBadges(
  stats: Record<string, any> | undefined,
  unit: string,
  t: TranslateFn
) {
  if (!stats || typeof stats !== "object") return null;
  const entries: Array<{ label: string; value: string; highlight?: boolean }> = [];
  if (typeof stats.threshold_area_km2 === "number") {
    entries.push({
      label: t("agent.gee.statArea"),
      value: `${stats.threshold_area_km2.toFixed(3)} km²`,
      highlight: true,
    });
  }
  if (typeof stats.mean === "number") {
    entries.push({
      label: t("agent.gee.statMean"),
      value: `${stats.mean.toFixed(4)} ${unit}`.trim(),
    });
  }
  if (typeof stats.min === "number") {
    entries.push({ label: t("agent.gee.statMin"), value: stats.min.toFixed(4) });
  }
  if (typeof stats.max === "number") {
    entries.push({ label: t("agent.gee.statMax"), value: stats.max.toFixed(4) });
  }
  if (entries.length === 0) return null;
  const kvSep = t("agent.gee.statKvSep");

  return (
    <div className="flex flex-wrap gap-2">
      {entries.map((entry) => (
        <span
          key={entry.label}
          className={
            entry.highlight
              ? "rounded-sp-sm border border-sp-accent/40 bg-sp-accent/10 px-2 py-1 text-xs font-semibold text-sp-accent"
              : "rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-1 text-xs text-sp-text-secondary"
          }
        >
          {entry.label}
          {kvSep}
          {entry.value}
        </span>
      ))}
    </div>
  );
}

export function GeeScriptConfirmCard({
  toolId,
  toolArgs = {},
  summary,
  scriptPreview,
  sessionId = null,
  eventSeq = null,
  runId = null,
  mapWorkspaceId = "manual",
  onViewOnMap,
  onOpenInCodeRunner,
}: GeeStreamCardProps) {
  const { locale, t } = useI18n();
  const propArtifactId =
    typeof summary?.artifact_id === "string" ? summary.artifact_id : null;
  const approvalId = typeof summary?.approval_id === "string" ? summary.approval_id : "";
  const quotaConfirmKey = summary?.quota_confirm_required === true ? "quota" : "";
  const preflightKey =
    toolId === "gee_export_preflight"
      ? `${typeof summary?.asset_id === "string" ? summary.asset_id : ""}::${typeof summary?.recommended_route === "string" ? summary.recommended_route : ""}`
      : "";
  const cardIdentityKey = `${toolId}::${approvalId}::${propArtifactId ?? ""}::${quotaConfirmKey}::${preflightKey}`;

  const [trackedIdentity, setTrackedIdentity] = useState<string>(cardIdentityKey);
  const [artifactId, setArtifactId] = useState<string | null>(propArtifactId);
  const [artifactRecord, setArtifactRecord] = useState<GeeArtifactRecord | null>(null);
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [scriptDoneResult, setScriptDoneResult] = useState<Record<string, any> | null>(null);
  const [downloadDoneSummary, setDownloadDoneSummary] = useState<Record<string, any> | null>(null);
  const [showCode, setShowCode] = useState(false);
  const provenanceDrawerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!showCode) return;
    const node = provenanceDrawerRef.current;
    if (node && typeof node.scrollIntoView === "function") {
      try {
        node.scrollIntoView({ block: "nearest", behavior: "smooth" });
      } catch {
        // Ignore in synthetic jsdom environments that reject smooth options
      }
    }
  }, [showCode]);
  const [resolvedPreview, setResolvedPreview] = useState<{
    approvalId: string;
    script: string | null;
    settled: boolean;
  }>({ approvalId: "", script: null, settled: false });

  if (trackedIdentity !== cardIdentityKey) {
    setTrackedIdentity(cardIdentityKey);
    setArtifactId(propArtifactId);
    setArtifactRecord(null);
    setBusy(false);
    setErrorMsg(null);
    setScriptDoneResult(null);
    setDownloadDoneSummary(null);
    setShowCode(false);
    setResolvedPreview({ approvalId: "", script: null, settled: false });
  }

  const artifact =
    artifactId && artifactRecord?.artifact_id === artifactId ? artifactRecord : null;

  useEffect(() => {
    if (toolId !== "gee_script_inspect" || !approvalId || scriptDoneResult) {
      return;
    }
    let cancelled = false;
    void geeScriptPreview(approvalId)
      .then((res) => {
        if (!cancelled) {
          const hydrated =
            typeof res?.script === "string" && res.script.trim().length > 0
              ? res.script
              : null;
          setResolvedPreview({
            approvalId,
            script: hydrated,
            settled: true,
          });
        }
      })
      .catch(() => {
        // Non-fatal in lightweight test fixtures without approval registry entry
        if (!cancelled) {
          setResolvedPreview({
            approvalId,
            script: null,
            settled: true,
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [toolId, approvalId, scriptDoneResult]);

  useEffect(() => {
    if (!artifactId) {
      setArtifactRecord(null);
      return;
    }
    let cancelled = false;
    void geeArtifactGet(artifactId, sessionId)
      .then((rec) => {
        if (!cancelled && rec?.artifact_id === artifactId) {
          setArtifactRecord(rec);
        }
      })
      .catch(() => {
        // Non-fatal in lightweight test fixtures without artifact persistence
      });
    return () => {
      cancelled = true;
    };
  }, [artifactId, sessionId]);

  // 1) Scientist-facing Cloud Analysis Plan & Quota Confirmation Card (de-editorized, read-only provenance drawer)
  if (toolId === "gee_script_inspect" && !scriptDoneResult) {
    const blockedReasons: string[] = Array.isArray(summary?.blocked_reasons)
      ? summary.blocked_reasons
      : [];
    const warnings: string[] = Array.isArray(summary?.scientific_warnings)
      ? summary.scientific_warnings
      : [];
    const findings: GeeScriptReviewFinding[] = Array.isArray(summary?.findings)
      ? summary.findings.filter(
          (item: unknown): item is GeeScriptReviewFinding =>
            Boolean(item && typeof item === "object" && typeof (item as { message?: unknown }).message === "string")
        )
      : [];
    const isBlocked = blockedReasons.length > 0 || !approvalId;
    const rawFallbackCode = scriptPreview || String(toolArgs?.script || "");
    const previewSettled =
      resolvedPreview.approvalId === approvalId && resolvedPreview.settled;
    const currentResolvedScript =
      resolvedPreview.approvalId === approvalId ? resolvedPreview.script : null;
    const awaitingRedactedHydration =
      Boolean(approvalId) &&
      !previewSettled &&
      !currentResolvedScript &&
      rawFallbackCode.includes("[local-reference]");
    const codeText =
      currentResolvedScript || (awaitingRedactedHydration ? "" : rawFallbackCode);
    const envReady = summary?.env_ready === true;

    const layerRec = extractDataLayerRecord(summary?.data_layer_record);
    const inferredDatasetMatch = codeText.match(/Image(?:Collection)?\(['"]([^'"]+)['"]\)/);
    const planDataset =
      layerRec?.dataset_id ||
      (typeof summary?.dataset_id === "string" && summary.dataset_id.trim()) ||
      (typeof toolArgs?.asset_id === "string" && toolArgs.asset_id.trim()) ||
      inferredDatasetMatch?.[1] ||
      null;
    const rawScale =
      layerRec?.analysis_scale_m ??
      layerRec?.native_scale_m ??
      (typeof summary?.scale_m === "number" ? summary.scale_m : undefined) ??
      (typeof toolArgs?.scale_m === "number" ? toolArgs.scale_m : undefined);
    const planScale = typeof rawScale === "number" && rawScale > 0 ? `${rawScale} m` : null;
    const planProjection =
      layerRec?.crs ||
      (typeof summary?.crs === "string" && summary.crs.trim()) ||
      (typeof toolArgs?.crs === "string" && toolArgs.crs.trim()) ||
      t("agent.gee.planDefaultProjection");
    const planEecu =
      typeof summary?.estimated_eecu_seconds === "number"
        ? `${summary.estimated_eecu_seconds.toFixed(1)} EECU-s`
        : typeof summary?.estimated_eecu === "string" && summary.estimated_eecu.trim()
          ? summary.estimated_eecu.trim()
          : t("agent.gee.planDefaultEecu");
    const planSummary =
      (typeof summary?.plan_summary === "string" && summary.plan_summary.trim()) ||
      (typeof summary?.summary === "string" && summary.summary.trim()) ||
      (typeof toolArgs?.summary === "string" && toolArgs.summary.trim()) ||
      null;

    const handleApproveRun = async () => {
      if (isBlocked || awaitingRedactedHydration || !codeText) return;
      setBusy(true);
      setErrorMsg(null);
      try {
        const bbox = Array.isArray(toolArgs?.bbox)
          ? (toolArgs.bbox as [number, number, number, number])
          : undefined;
        const res = await geeScriptExecute(approvalId, codeText, bbox, {
          sessionId,
          originEventSeq: eventSeq,
          originRunId: runId,
        });
        setScriptDoneResult(res);
        if (typeof res?.artifact_id === "string") {
          setArtifactId(res.artifact_id);
        }
      } catch (err: any) {
        setErrorMsg(err?.message || String(err));
      } finally {
        setBusy(false);
      }
    };

    return (
      <div
        data-testid="gee-script-confirm-card"
        className="w-full rounded-sp-card border border-sp-line bg-sp-surface p-3 shadow-sp-card flex flex-col gap-3"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs font-semibold text-sp-text">
            {isBlocked ? (
              <ShieldAlert className="h-4 w-4 text-sp-danger-text shrink-0" />
            ) : (
              <ShieldCheck className="h-4 w-4 text-sp-accent shrink-0" />
            )}
            <span>{t("agent.gee.scriptConfirmTitle")}</span>
          </div>
          <button
            type="button"
            data-testid="cloud-analysis-provenance-toggle"
            aria-expanded={showCode}
            onClick={() => setShowCode((v) => !v)}
            className="text-[13px] text-sp-text-muted hover:text-sp-text inline-flex items-center gap-1 cursor-pointer"
          >
            <Code2 className="h-3.5 w-3.5" />
            <span>{showCode ? t("agent.gee.hideCode") : t("agent.gee.showCode")}</span>
          </button>
        </div>

        <div
          data-testid="cloud-analysis-plan-summary"
          className="grid grid-cols-2 gap-2 rounded-sp-md border border-sp-line bg-sp-surface-muted p-3 text-xs"
        >
          {planDataset && (
            <div className="flex flex-col gap-1 col-span-2">
              <span className="text-xs text-sp-text-muted">{t("agent.gee.planDatasetLabel")}</span>
              <span className="font-mono text-sp-text truncate" title={planDataset}>{planDataset}</span>
            </div>
          )}
          {planScale && (
            <div className="flex flex-col gap-1">
              <span className="text-xs text-sp-text-muted">{t("agent.gee.planScaleLabel")}</span>
              <span className="font-mono text-sp-text">{planScale}</span>
            </div>
          )}
          <div className="flex flex-col gap-1">
            <span className="text-xs text-sp-text-muted">{t("agent.gee.planProjectionLabel")}</span>
            <span className="font-mono text-sp-text">{planProjection}</span>
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-xs text-sp-text-muted">{t("agent.gee.planEecuLabel")}</span>
            <span className="font-mono text-sp-text">{planEecu}</span>
          </div>
          {planSummary && (
            <div className="flex flex-col gap-1 col-span-2">
              <span className="text-xs text-sp-text-muted">{t("agent.gee.planSummaryLabel")}</span>
              <span className="text-sp-text leading-relaxed">{planSummary}</span>
            </div>
          )}
        </div>

        {isBlocked ? (
          <div className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg p-3 text-xs text-sp-danger-text flex flex-col gap-1">
            <span className="font-semibold">{t("agent.gee.scriptBlockedHeading")}</span>
            {blockedReasons.map((reason, idx) => (
              <span key={idx}>· {reason}</span>
            ))}
          </div>
        ) : (
          <div className="text-xs text-sp-text-secondary leading-relaxed">
            {t("agent.gee.scriptPassedHint")}
            {!envReady && (
              <span className="block mt-1 text-sp-text-muted">
                {t("agent.gee.scriptEnvFirstRunHint")}
              </span>
            )}
          </div>
        )}

        {findings.length > 0 ? (
          <div
            data-testid="gee-script-findings"
            className="rounded-sp-md border border-sp-warning-text/30 bg-sp-surface-muted p-3 text-xs flex flex-col gap-2"
          >
            <div className="flex items-center gap-2 font-semibold text-sp-text">
              <AlertTriangle className="h-4 w-4 text-sp-warning-text shrink-0" />
              <span>{t("agent.gee.findingsHeading")}</span>
            </div>
            <div className="flex flex-col gap-1">
              {findings.map((finding, idx) => {
                const sev = String(finding.severity || "").toUpperCase();
                const sevLabel =
                  sev === "ERROR"
                    ? t("agent.gee.findingSeverityError")
                    : sev === "INFO"
                      ? t("agent.gee.findingSeverityInfo")
                      : t("agent.gee.findingSeverityWarn");
                const sevClass =
                  sev === "ERROR"
                    ? "bg-sp-danger-bg text-sp-danger-text"
                    : sev === "INFO"
                      ? "bg-sp-surface border border-sp-line text-sp-text-secondary"
                      : "bg-sp-warning-bg text-sp-warning-text";
                return (
                  <div
                    key={idx}
                    className="flex flex-wrap items-baseline gap-2 text-xs text-sp-text-secondary"
                  >
                    <span className={`rounded-sp-sm px-2 py-0 font-semibold ${sevClass}`}>
                      {sevLabel}
                    </span>
                    {typeof finding.line === "number" && finding.line > 0 && (
                      <span className="font-mono text-sp-text-muted">L{finding.line}</span>
                    )}
                    <span className="text-sp-text">{finding.message}</span>
                  </div>
                );
              })}
            </div>
          </div>
        ) : (
          warnings.length > 0 && (
            <div className="rounded-sp-md border border-sp-warning-text/30 bg-sp-warning-bg p-3 text-xs text-sp-warning-text flex flex-col gap-1">
              <div className="flex items-center gap-2 font-semibold">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                <span>{t("agent.gee.calibrationWarningHeading")}</span>
              </div>
              {warnings.map((w, idx) => (
                <span key={idx}>· {w}</span>
              ))}
            </div>
          )
        )}

        {showCode && (codeText || awaitingRedactedHydration) && (
          <div ref={provenanceDrawerRef} className="flex flex-col gap-1">
            <span className="text-xs text-sp-text-muted">{t("agent.gee.provenanceDrawerHint")}</span>
            <pre
              data-testid="gee-script-code-preview"
              className="max-h-48 overflow-auto rounded-sp-md border border-sp-line bg-sp-surface-muted p-3 text-xs font-mono text-sp-text leading-relaxed select-text"
            >
              {awaitingRedactedHydration ? t("agent.gee.hydratingScriptPreview") : codeText}
            </pre>
          </div>
        )}

        {errorMsg && (
          <div role="alert" className="text-xs text-sp-danger-text break-words">
            {errorMsg}
          </div>
        )}

        {(!isBlocked || (onOpenInCodeRunner && codeText)) && (
          <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
            {onOpenInCodeRunner && codeText && !awaitingRedactedHydration && (
              <button
                type="button"
                disabled={busy}
                data-testid="gee-open-in-code-runner-btn"
                onClick={() => {
                  const bbox = Array.isArray(toolArgs?.bbox) && toolArgs.bbox.length === 4
                    ? (toolArgs.bbox as [number, number, number, number])
                    : null;
                  const lang = String(toolArgs?.language || summary?.language || "").toLowerCase() === "javascript"
                    ? "javascript"
                    : "python";
                  onOpenInCodeRunner({
                    scriptId: typeof summary?.script_id === "string" ? summary.script_id : null,
                    title: planDataset || planSummary || t("agent.gee.scriptConfirmTitle"),
                    code: codeText,
                    language: lang,
                    bbox,
                    scaleM: typeof rawScale === "number" && rawScale > 0 ? rawScale : null,
                    projectId:
                      typeof toolArgs?.project_id === "string"
                        ? toolArgs.project_id
                        : typeof summary?.project_id === "string"
                          ? summary.project_id
                          : null,
                    approvalId: approvalId || null,
                  });
                }}
                className="h-8 px-3 rounded-sp-card border border-sp-line bg-sp-surface text-[13px] font-semibold text-sp-text hover:bg-sp-hover disabled:opacity-50 inline-flex items-center gap-2 cursor-pointer"
              >
                <Code2 className="h-3.5 w-3.5 shrink-0" />
                <span>{t("agent.gee.openInCodeRunnerBtn")}</span>
              </button>
            )}
            {!isBlocked && (
              <button
                type="button"
                disabled={busy || awaitingRedactedHydration}
                data-testid="gee-approve-run-script-btn"
                onClick={() => void handleApproveRun()}
                className="h-8 px-4 rounded-sp-card bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 disabled:opacity-50 inline-flex items-center gap-2 cursor-pointer"
              >
                {busy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Play className="h-3.5 w-3.5" />
                )}
                <span>
                  {busy ? t("agent.gee.runningScriptBtn") : t("agent.gee.approveRunScriptBtn")}
                </span>
              </button>
            )}
          </div>
        )}
      </div>
    );
  }

  // 1.5) Offline Export Preflight Gate Card (must precede quota guardrail check)
  if (toolId === "gee_export_preflight") {
    const isReady = summary?.ready === true;
    const rawGrid = (summary?.grid_plan || {}) as Record<string, unknown>;
    const rawWidth =
      typeof summary?.raw_width_px === "number"
        ? summary.raw_width_px
        : Number(rawGrid.full_width ?? 0);
    const rawHeight =
      typeof summary?.raw_height_px === "number"
        ? summary.raw_height_px
        : Number(rawGrid.full_height ?? 0);
    const rawChunks =
      typeof summary?.raw_total_chunks === "number"
        ? summary.raw_total_chunks
        : Number(rawGrid.total_chunks ?? 0);
    const estimatedMb =
      typeof summary?.estimated_mb === "number"
        ? summary.estimated_mb
        : Number(rawGrid.estimated_mb ?? 0);
    const tileSafety = typeof summary?.tile_safety === "string" ? summary.tile_safety : "";
    const tileSafetyReason =
      typeof summary?.tile_safety_reason === "string" ? summary.tile_safety_reason : "";
    const recommendedRoute =
      typeof summary?.recommended_route === "string" ? summary.recommended_route : "";
    const routeLabel =
      recommendedRoute === "needs_parameters"
        ? t("agent.gee.preflightRouteNeedsParams")
        : recommendedRoute === "external_batch_export"
          ? t("agent.gee.preflightRouteExternal")
          : recommendedRoute === "local_chunked_geotiff_confirm"
            ? t("agent.gee.preflightRouteConfirm")
            : recommendedRoute === "local_chunked_geotiff_auto"
              ? t("agent.gee.preflightRouteAuto")
              : recommendedRoute;
    const missingParams = Array.isArray(summary?.missing_parameters)
      ? summary.missing_parameters.filter((x: unknown): x is string => typeof x === "string")
      : [];
    const preflightWarnings = Array.isArray(summary?.warnings)
      ? summary.warnings.filter(
          (x: unknown): x is string =>
            typeof x === "string" &&
            x.trim().length > 0 &&
            x.trim() !== tileSafetyReason.trim()
        )
      : [];
    const safeMb = Number.isFinite(estimatedMb) ? estimatedMb.toFixed(1) : "0.0";

    return (
      <div
        data-testid="gee-export-preflight-card"
        className="w-full rounded-sp-card border border-sp-line bg-sp-surface p-3 shadow-sp-card flex flex-col gap-3"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs font-semibold text-sp-text">
            {isReady ? (
              <ShieldCheck className="h-4 w-4 text-sp-accent shrink-0" />
            ) : (
              <AlertTriangle className="h-4 w-4 text-sp-status-warning shrink-0" />
            )}
            <span>{t("agent.gee.preflightCardTitle")}</span>
          </div>
          <span
            className={
              isReady
                ? "shrink-0 rounded-full bg-sp-accent/10 px-2 py-0 text-xs font-semibold text-sp-accent"
                : "shrink-0 rounded-full bg-sp-warning-bg px-2 py-0 text-xs font-semibold text-sp-warning-text"
            }
          >
            {isReady
              ? t("agent.gee.preflightReadyBadge")
              : t("agent.gee.preflightBlockedBadge")}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary">
          {(rawWidth > 0 || rawHeight > 0 || rawChunks > 0) && (
            <span className="font-mono text-sp-text">
              {t("agent.gee.preflightGridSummary", {
                width: String(Math.round(rawWidth)),
                height: String(Math.round(rawHeight)),
                chunks: String(Math.round(rawChunks)),
                mb: safeMb,
              })}
            </span>
          )}
          {tileSafety && (
            <span
              className={
                tileSafety === "tile_unsafe"
                  ? "rounded-sp-sm bg-sp-danger-bg px-2 py-0 font-semibold text-sp-danger-text"
                  : "rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-0 text-sp-text-secondary"
              }
            >
              {tileSafety === "tile_unsafe"
                ? t("agent.gee.preflightTileUnsafe")
                : t("agent.gee.preflightTileSafe")}
            </span>
          )}
          {routeLabel && (
            <span className="text-sp-text font-semibold">
              {t("agent.gee.preflightRoutePrefix", { route: routeLabel })}
            </span>
          )}
        </div>

        {tileSafetyReason && (
          <div className="text-xs text-sp-text-secondary leading-relaxed">
            {tileSafetyReason}
          </div>
        )}

        {missingParams.length > 0 && (
          <div className="rounded-sp-md border border-sp-warning-text/30 bg-sp-warning-bg p-3 text-xs text-sp-warning-text">
            {t("agent.gee.preflightMissingParams", { params: missingParams.join(", ") })}
          </div>
        )}

        {preflightWarnings.length > 0 && (
          <div className="rounded-sp-md border border-sp-warning-text/30 bg-sp-warning-bg p-3 text-xs text-sp-warning-text flex flex-col gap-1">
            {preflightWarnings.map((w, idx) => (
              <span key={idx}>· {w}</span>
            ))}
          </div>
        )}

        {renderProvenanceStrip(summary?.data_layer_record, t)}
      </div>
    );
  }

  // 2) Quota & Scientific Resolution Guardrail Choice Card (> 9 chunks)
  if (summary?.quota_confirm_required === true && !downloadDoneSummary) {
    const plan = summary?.grid_plan || {};
    const handleResolutionChoice = async (fullRes: boolean) => {
      setBusy(true);
      setErrorMsg(null);
      try {
        const res = await geeChunkedDownload(
          {
            asset_id: String(
              summary?.asset_id || toolArgs?.asset_id || "COPERNICUS/S2_SR_HARMONIZED"
            ),
            index_name: toolArgs?.index_name,
            bands: toolArgs?.bands,
            reducer: toolArgs?.reducer,
            bbox: plan?.bbox || toolArgs?.bbox,
            start_date: toolArgs?.start_date,
            end_date: toolArgs?.end_date,
            max_cloud: toolArgs?.max_cloud,
            scale_m: toolArgs?.scale_m,
            confirm_full_resolution: fullRes,
            use_preview_scale: !fullRes,
          },
          {
            sessionId,
            originEventSeq: eventSeq,
            originRunId: runId,
          }
        );
        setDownloadDoneSummary(res);
        if (typeof res?.artifact_id === "string") {
          setArtifactId(res.artifact_id);
        }
      } catch (err: any) {
        setErrorMsg(err?.message || String(err));
      } finally {
        setBusy(false);
      }
    };

    return (
      <div
        data-testid="gee-quota-confirm-card"
        className="w-full rounded-sp-card border border-sp-line bg-sp-surface p-3 shadow-sp-card flex flex-col gap-3"
      >
        <div className="flex items-center gap-2 text-xs font-semibold text-sp-text">
          <AlertTriangle className="h-4 w-4 text-sp-status-warning shrink-0" />
          <span>{t("agent.gee.quotaGuardrailTitle")}</span>
        </div>
        <p className="text-xs text-sp-text-secondary leading-relaxed">
          {locale === "zh-CN" && summary?.message_zh
            ? summary.message_zh
            : t("agent.gee.quotaGuardrailFallback", {
                scale: plan.requested_scale_m ?? 10,
                chunks: plan.total_chunks ?? 12,
                width: plan.full_width ?? 0,
                height: plan.full_height ?? 0,
                mb: Number(plan.estimated_mb ?? 0).toFixed(1),
              })}
        </p>
        {errorMsg && (
          <div role="alert" className="text-xs text-sp-danger-text break-words">
            {errorMsg}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-2 pt-1">
          <button
            type="button"
            disabled={busy}
            data-testid="gee-confirm-full-res-btn"
            onClick={() => void handleResolutionChoice(true)}
            className="h-8 px-3 rounded-sp-card bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 disabled:opacity-50 inline-flex items-center gap-2 cursor-pointer"
          >
            {busy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Download className="h-3.5 w-3.5" />
            )}
            <span>
              {t("agent.gee.fullResMosaicBtn", {
                scale: plan.requested_scale_m ?? 10,
                chunks: plan.total_chunks ?? 12,
              })}
            </span>
          </button>
          <button
            type="button"
            disabled={busy}
            data-testid="gee-confirm-preview-res-btn"
            onClick={() => void handleResolutionChoice(false)}
            className="h-8 px-3 rounded-sp-card border border-sp-line bg-sp-surface text-[13px] font-semibold text-sp-text hover:bg-sp-hover disabled:opacity-50 inline-flex items-center gap-2 cursor-pointer"
          >
            <span>
              {t("agent.gee.previewResBtn", {
                scale: plan.suggested_preview_scale_m ?? 30,
              })}
            </span>
          </button>
        </div>
      </div>
    );
  }

  // 3) Artifact Card (Cloud Analysis / Change Detection / Time Series / Stitched GeoTIFF / Executed Script)
  const effectiveSummary = downloadDoneSummary || scriptDoneResult || summary || {};
  const effectiveOperation = String(
    artifact?.operation || effectiveSummary?.operation || toolArgs?.operation || ""
  );
  const rawSeries: GeeTimeSeriesWindow[] = Array.isArray(effectiveSummary?.series)
    ? effectiveSummary.series
    : Array.isArray(artifact?.series)
    ? artifact.series
    : Array.isArray(artifact?.stats?.series)
    ? artifact.stats.series
    : Array.isArray(effectiveSummary?.stats?.series)
    ? effectiveSummary.stats.series
    : [];
  const isTimeSeries = effectiveOperation === "time_series" || rawSeries.length > 0;
  const unitStr = String(
    artifact?.unit ||
      effectiveSummary?.unit ||
      effectiveSummary?.index_name ||
      toolArgs?.index_name ||
      ""
  );
  const title =
    artifact?.title ||
    effectiveSummary?.title ||
    effectiveSummary?.file_name ||
    (isTimeSeries
      ? t("agent.gee.defaultTimeSeriesTitle")
      : t("agent.gee.defaultArtifactTitle"));
  const hasSwipePair = Boolean(
    artifact &&
      (artifact.before_tile_url_template || artifact.before_preview_data_url) &&
      (artifact.after_tile_url_template || artifact.after_preview_data_url)
  );
  const statsObj = artifact?.stats || effectiveSummary?.stats || effectiveSummary?.result;
  const bytesWritten =
    artifact?.size_bytes ??
    (typeof effectiveSummary?.bytes_written === "number"
      ? effectiveSummary.bytes_written
      : null);

  const doneScriptCode =
    (resolvedPreview.approvalId === approvalId ? resolvedPreview.script : null) ||
    scriptPreview ||
    (typeof toolArgs?.script === "string" ? toolArgs.script : "");
  const canOpenDoneInCodeRunner = Boolean(
    onOpenInCodeRunner &&
      (doneScriptCode || effectiveSummary?.script_id || summary?.script_id)
  );

  return (
    <div
      data-testid="gee-artifact-card"
      className="w-full rounded-sp-card border border-sp-line bg-sp-surface p-3 shadow-sp-card flex flex-col gap-3"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0">
          <CheckCircle2 className="h-4 w-4 text-sp-success-text shrink-0" />
          <span className="text-xs font-semibold text-sp-text truncate">{title}</span>
        </div>
        {typeof bytesWritten === "number" && bytesWritten > 0 && (
          <span className="shrink-0 rounded-full bg-sp-surface-muted px-2 py-1 text-xs font-mono text-sp-text-secondary">
            GeoTIFF · {formatBytes(bytesWritten)}
          </span>
        )}
      </div>

      {/* Inline Thumbnail(s) or Time-Series Visualization */}
      {hasSwipePair && artifact ? (
        <div className="grid grid-cols-3 gap-2">
          {artifact.before_preview_data_url && (
            <div className="flex flex-col gap-1">
              <img
                src={artifact.before_preview_data_url}
                alt={t("agent.gee.beforePreviewAlt")}
                className="h-28 w-full rounded-sp-md border border-sp-line object-cover bg-sp-surface-muted"
              />
              <span className="text-xs text-center text-sp-text-muted">
                {t("agent.gee.beforeLabel")}
              </span>
            </div>
          )}
          {artifact.after_preview_data_url && (
            <div className="flex flex-col gap-1">
              <img
                src={artifact.after_preview_data_url}
                alt={t("agent.gee.afterPreviewAlt")}
                className="h-28 w-full rounded-sp-md border border-sp-line object-cover bg-sp-surface-muted"
              />
              <span className="text-xs text-center text-sp-text-muted">
                {t("agent.gee.afterLabel")}
              </span>
            </div>
          )}
          {artifact.preview_data_url && (
            <div className="flex flex-col gap-1">
              <img
                src={artifact.preview_data_url}
                alt={t("agent.gee.diffPreviewAlt")}
                className="h-28 w-full rounded-sp-md border border-sp-line object-cover bg-sp-surface-muted"
              />
              <span className="text-xs text-center text-sp-text-muted">
                {t("agent.gee.diffLabel")}
              </span>
            </div>
          )}
        </div>
      ) : artifact?.preview_data_url ? (
        <div className="flex items-center gap-3">
          <img
            src={artifact.preview_data_url}
            alt={title}
            className="h-32 w-32 rounded-sp-md border border-sp-line object-cover bg-sp-surface-muted shrink-0"
          />
          <div className="flex flex-col gap-2 min-w-0 flex-1">
            {renderStatsBadges(statsObj, unitStr, t)}
            {typeof effectiveSummary?.file_name === "string" && (
              <span className="text-xs font-mono text-sp-text-muted truncate">
                {t("agent.gee.filePrefix", { name: effectiveSummary.file_name })}
              </span>
            )}
            {typeof effectiveSummary?.chunks_stitched === "number" && (
              <span className="text-xs text-sp-text-muted">
                {t("agent.gee.chunksStitchedSummary", {
                  chunks: effectiveSummary.chunks_stitched,
                })}
              </span>
            )}
          </div>
        </div>
      ) : isTimeSeries ? (
        <div className="flex flex-col gap-2">
          {renderTimeSeriesTable(rawSeries, unitStr, t)}
          {renderStatsBadges(statsObj, unitStr, t)}
        </div>
      ) : (
        renderStatsBadges(statsObj, unitStr, t)
      )}

      {renderProvenanceStrip(
        artifact?.data_layer_record ??
          effectiveSummary?.data_layer_record ??
          summary?.data_layer_record,
        t
      )}

      {renderHealingAndEecuStrip(
        artifact?.healing_log?.length
          ? artifact.healing_log
          : effectiveSummary?.healing_log ?? summary?.healing_log,
        artifact?.estimated_eecu_seconds ??
          effectiveSummary?.estimated_eecu_seconds ??
          summary?.estimated_eecu_seconds,
        t
      )}

      {((artifact && (artifact.tile_url_template || artifact.preview_data_url || artifact.vector_geojson)) ||
        canOpenDoneInCodeRunner) && (
        <div className="flex flex-wrap items-center gap-2 pt-1">
          {artifact && (artifact.tile_url_template || artifact.preview_data_url || artifact.vector_geojson) && (
            <button
              type="button"
              data-testid="gee-push-to-map-btn"
              onClick={() => {
                pushGeeArtifactToMap(artifact, "single", mapWorkspaceId, {
                  createdAtEventSeq: eventSeq,
                });
                onViewOnMap?.();
              }}
              className="h-7 px-3 rounded-sp-md border border-sp-line bg-sp-surface text-[13px] font-semibold text-sp-text hover:bg-sp-hover inline-flex items-center gap-2 cursor-pointer"
            >
              <Layers className="h-3.5 w-3.5 text-sp-accent" />
              <span>{t("agent.gee.pushToMapBtn")}</span>
            </button>
          )}
          {hasSwipePair && artifact && (
            <button
              type="button"
              data-testid="gee-push-swipe-btn"
              onClick={() => {
                pushGeeArtifactToMap(artifact, "swipe", mapWorkspaceId, {
                  createdAtEventSeq: eventSeq,
                });
                onViewOnMap?.();
              }}
              className="h-7 px-3 rounded-sp-md bg-sp-accent/12 border border-sp-accent/40 text-[13px] font-semibold text-sp-accent hover:bg-sp-accent/18 inline-flex items-center gap-2 cursor-pointer"
            >
              <Columns2 className="h-3.5 w-3.5" />
              <span>{t("agent.gee.enableSwipeBtn")}</span>
            </button>
          )}
          {canOpenDoneInCodeRunner && onOpenInCodeRunner && (
            <button
              type="button"
              data-testid="gee-artifact-open-in-code-runner-btn"
              onClick={() => {
                const bbox = Array.isArray(toolArgs?.bbox) && toolArgs.bbox.length === 4
                  ? (toolArgs.bbox as [number, number, number, number])
                  : Array.isArray(artifact?.bbox) && artifact.bbox.length === 4
                    ? (artifact.bbox as [number, number, number, number])
                    : null;
                const lang = String(toolArgs?.language || effectiveSummary?.language || "").toLowerCase() === "javascript"
                  ? "javascript"
                  : "python";
                onOpenInCodeRunner({
                  scriptId:
                    typeof effectiveSummary?.script_id === "string"
                      ? effectiveSummary.script_id
                      : typeof summary?.script_id === "string"
                        ? summary.script_id
                        : null,
                  title,
                  code: doneScriptCode,
                  language: lang,
                  bbox,
                  scaleM:
                    typeof toolArgs?.scale_m === "number"
                      ? toolArgs.scale_m
                      : typeof effectiveSummary?.scale_m === "number"
                        ? effectiveSummary.scale_m
                        : null,
                  projectId:
                    typeof toolArgs?.project_id === "string"
                      ? toolArgs.project_id
                      : typeof effectiveSummary?.project_id === "string"
                        ? effectiveSummary.project_id
                        : null,
                  approvalId: approvalId || null,
                });
              }}
              className="h-7 px-3 rounded-sp-md border border-sp-line bg-sp-surface text-[13px] font-semibold text-sp-text hover:bg-sp-hover inline-flex items-center gap-2 cursor-pointer"
            >
              <Code2 className="h-3.5 w-3.5 shrink-0" />
              <span>{t("agent.gee.openInCodeRunnerBtn")}</span>
            </button>
          )}
        </div>
      )}
    </div>
  );
}
