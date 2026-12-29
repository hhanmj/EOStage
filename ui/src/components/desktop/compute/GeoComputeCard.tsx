import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Cpu,
  FileCode2,
  GitBranch,
  Image as ImageIcon,
  XCircle,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  computeReadQuicklookDataUrl,
  formatPythonEnvLabel,
  middleTruncatePath,
} from "../../../lib/workspaceComputeBridge.ts";
import type {
  GeoComputeArtifact,
  GeoComputeOutput,
} from "../../../shell/api/workspaceComputeTypes.ts";

const STRICT_PNG_DATA_URL_RE = /^data:image\/png;base64,[A-Za-z0-9+/=]+$/;

export function parseGeoComputeOutput(raw: unknown): GeoComputeOutput | null {
  let obj: unknown = raw;
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!trimmed.startsWith("{")) return null;
    try {
      obj = JSON.parse(trimmed);
    } catch {
      return null;
    }
  }
  if (!obj || typeof obj !== "object") return null;
  const rec = obj as Record<string, unknown>;
  if (
    typeof rec.run_id === "string" &&
    typeof rec.workspace_id === "string" &&
    typeof rec.status === "string" &&
    rec.script &&
    typeof rec.script === "object" &&
    Array.isArray(rec.artifacts)
  ) {
    return rec as unknown as GeoComputeOutput;
  }
  return null;
}

function formatDuration(ms: number): string {
  if (ms < 1000) return t("agent.geoCompute.durationMs", { ms: Math.round(ms) });
  return t("agent.geoCompute.durationSec", { sec: (ms / 1000).toFixed(2) });
}

function formatNumber(n: number | null | undefined): string {
  if (typeof n !== "number" || !Number.isFinite(n)) return "-";
  return Math.abs(n) >= 1000 || (Math.abs(n) > 0 && Math.abs(n) < 0.01)
    ? n.toExponential(2)
    : Number(n.toFixed(3)).toString();
}

function warningLabel(code: string): string {
  if (code === "MISSING_CRS") return t("agent.geoCompute.warningMissingCrs");
  if (code === "ALL_NODATA") return t("agent.geoCompute.warningAllNodata");
  if (code === "CONSTANT_ARRAY") return t("agent.geoCompute.warningConstantArray");
  return code;
}

function ArtifactQuicklookPreview({
  workspaceId,
  pngRelPath,
}: {
  workspaceId: string;
  pngRelPath: string;
}) {
  const [dataUrl, setDataUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    setLoading(true);
    setError(null);
    void computeReadQuicklookDataUrl(workspaceId, pngRelPath)
      .then((res) => {
        if (!active) return;
        if (!res.data_url || !STRICT_PNG_DATA_URL_RE.test(res.data_url)) {
          setError(t("agent.geoCompute.quicklookInvalidDataUrl"));
          setDataUrl(null);
        } else {
          setDataUrl(res.data_url);
        }
      })
      .catch((err) => {
        if (!active) return;
        setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [workspaceId, pngRelPath]);

  if (loading) {
    return (
      <div className="mt-2 inline-flex items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs text-sp-text-muted">
        <ImageIcon className="h-3.5 w-3.5" />
        <span>{t("agent.geoCompute.quicklookLoading")}</span>
      </div>
    );
  }
  if (error || !dataUrl) {
    return (
      <div className="mt-2 rounded-sp-sm border border-sp-warning-text/30 bg-sp-warning-bg px-2.5 py-1.5 text-xs text-sp-warning-text">
        {t("agent.geoCompute.quicklookError", {
          error: error ?? t("agent.geoCompute.quicklookUnavailable"),
        })}
      </div>
    );
  }
  return (
    <div className="mt-2 overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface">
      <img
        src={dataUrl}
        alt={t("agent.geoCompute.quicklookAlt")}
        className="max-h-56 w-full object-contain"
        data-testid="geo-compute-quicklook-img"
      />
    </div>
  );
}

function ArtifactRow({
  workspaceId,
  artifact,
}: {
  workspaceId: string;
  artifact: GeoComputeArtifact;
}) {
  const health = artifact.health_check;
  const validPct =
    health && typeof health.valid_fraction === "number"
      ? (health.valid_fraction * 100).toFixed(1)
      : null;
  const zeroIsValid =
    health != null &&
    (health.nodata === null || health.nodata === undefined || Number(health.nodata) !== 0);

  return (
    <div className="rounded-sp-md border border-sp-line bg-sp-surface p-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span
          title={artifact.rel_path}
          className="truncate font-mono text-xs font-medium text-sp-text"
        >
          {middleTruncatePath(artifact.rel_path)}
        </span>
        <span className="rounded-full border border-sp-line bg-sp-card px-2 py-0.5 text-xs text-sp-text-secondary">
          {artifact.kind}
        </span>
      </div>

      {health && (
        <div className="mt-2 space-y-1.5">
          <div className="flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary">
            {validPct !== null && (
              <span className="rounded-sp-sm bg-sp-card px-2 py-0.5 font-medium text-sp-text">
                {t("agent.geoCompute.validFraction", { pct: validPct })}
              </span>
            )}
            {health.crs && (
              <span className="font-mono text-xs text-sp-text-muted">
                {t("agent.geoCompute.crsLabel", { crs: health.crs })}
              </span>
            )}
            {health.shape && health.shape.length > 0 && (
              <span className="font-mono text-xs text-sp-text-muted">
                {t("agent.geoCompute.shapeLabel", { shape: health.shape.join("x") })}
              </span>
            )}
          </div>

          {health.stats && (
            <div className="font-mono text-xs text-sp-text-muted">
              {t("agent.geoCompute.statsRange", {
                min: formatNumber(health.stats.min),
                max: formatNumber(health.stats.max),
                p50: formatNumber(health.stats.p50),
              })}
            </div>
          )}

          {zeroIsValid && (
            <div
              className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-0.5 text-xs text-sp-text-secondary"
              data-testid="geo-compute-zero-valid-badge"
            >
              {t("agent.geoCompute.nodataZeroNotice")}
            </div>
          )}

          {health.warnings && health.warnings.length > 0 && (
            <div className="flex flex-wrap gap-1.5 pt-0.5">
              {health.warnings.map((code) => (
                <span
                  key={code}
                  className="inline-flex items-center gap-1 rounded-full border border-sp-warning-text/30 bg-sp-warning-bg px-2 py-0.5 text-xs font-medium text-sp-warning-text"
                  data-testid={`geo-compute-warning-${code}`}
                >
                  <AlertTriangle className="h-3 w-3" />
                  {warningLabel(code)}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {artifact.quicklook?.png_rel_path && (
        <ArtifactQuicklookPreview
          workspaceId={workspaceId}
          pngRelPath={artifact.quicklook.png_rel_path}
        />
      )}
    </div>
  );
}

export interface GeoComputeCardProps {
  output: GeoComputeOutput;
  onOpenLineage?: (workspaceId: string, runId: string) => void;
  onOpenInCodeRunner?: (output: GeoComputeOutput) => void;
}

export function GeoComputeCard({
  output,
  onOpenLineage,
  onOpenInCodeRunner,
}: GeoComputeCardProps) {
  const [logsExpanded, setLogsExpanded] = useState(false);

  const statusMeta =
    output.status === "succeeded"
      ? {
          label: t("agent.geoCompute.statusSucceeded"),
          badgeClass: "bg-sp-success-bg text-sp-success-text",
          Icon: CheckCircle2,
        }
      : output.status === "timed_out"
        ? {
            label: t("agent.geoCompute.statusTimedOut"),
            badgeClass: "bg-sp-warning-bg text-sp-warning-text",
            Icon: Clock,
          }
        : output.status === "cancelled"
          ? {
              label: t("agent.geoCompute.statusCancelled"),
              badgeClass: "bg-sp-card text-sp-text-muted",
              Icon: XCircle,
            }
          : {
              label: t("agent.geoCompute.statusFailed"),
              badgeClass: "bg-sp-danger-bg text-sp-danger-text",
              Icon: XCircle,
            };

  const StatusIcon = statusMeta.Icon;

  return (
    <div
      className="rounded-sp-card border border-sp-line bg-sp-card p-3.5"
      data-testid="geo-compute-card"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Cpu className="h-4 w-4 shrink-0 text-sp-accent" />
          <span className="text-xs font-semibold text-sp-text">
            {t("agent.geoCompute.cardTitle")}
          </span>
          <span
            className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium ${statusMeta.badgeClass}`}
          >
            <StatusIcon className="h-3 w-3" />
            {statusMeta.label}
          </span>
        </div>

        <div className="flex items-center gap-2">
          <span className="font-mono text-xs text-sp-text-muted">
            {formatDuration(output.duration_ms)}
          </span>
          <span className="font-mono text-xs text-sp-text-muted">
            {t("agent.geoCompute.exitCode", { code: output.exit_code })}
          </span>
          {onOpenInCodeRunner && output.script.rel_path && (
            <button
              type="button"
              onClick={() => onOpenInCodeRunner(output)}
              data-testid="geo-compute-open-in-code-runner-btn"
              className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover cursor-pointer"
            >
              <FileCode2 className="h-3.5 w-3.5 text-sp-accent" />
              {t("agent.geoCompute.openInCodeRunnerBtn")}
            </button>
          )}
          {onOpenLineage && (
            <button
              type="button"
              onClick={() => onOpenLineage(output.workspace_id, output.run_id)}
              className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-accent transition-colors hover:bg-sp-hover"
            >
              <GitBranch className="h-3.5 w-3.5" />
              {t("agent.geoCompute.lineageBtn")}
            </button>
          )}
        </div>
      </div>

      <div className="mt-2 flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary">
        <span
          title={output.script.rel_path}
          className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs"
        >
          <FileCode2 className="h-3 w-3 text-sp-text-muted" />
          {middleTruncatePath(output.script.rel_path)}
        </span>
        {output.env_fingerprint && formatPythonEnvLabel(output.env_fingerprint) && (
          <span
            className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-muted"
            data-testid="geo-compute-env-badge"
          >
            {formatPythonEnvLabel(output.env_fingerprint)}
          </span>
        )}
      </div>

      <div className="mt-3 space-y-2">
        <div className="text-xs font-medium text-sp-text-secondary">
          {t("agent.geoCompute.artifactsHeading")}
        </div>
        {output.artifacts.length === 0 ? (
          <div className="text-xs text-sp-text-muted">
            {t("agent.geoCompute.noArtifacts")}
          </div>
        ) : (
          <div className="space-y-2">
            {output.artifacts.map((artifact) => (
              <ArtifactRow
                key={`${artifact.rel_path}:${artifact.sha256}`}
                workspaceId={output.workspace_id}
                artifact={artifact}
              />
            ))}
          </div>
        )}
      </div>

      {(output.logs.stdout || output.logs.stderr) && (
        <div className="mt-3 border-t border-sp-line pt-2.5">
          <button
            type="button"
            onClick={() => setLogsExpanded((v) => !v)}
            className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary transition-colors hover:text-sp-text"
          >
            {logsExpanded ? (
              <ChevronDown className="h-3.5 w-3.5" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5" />
            )}
            {logsExpanded
              ? t("agent.geoCompute.logsToggleHide")
              : t("agent.geoCompute.logsToggleShow")}
          </button>

          {logsExpanded && (
            <div className="mt-2 space-y-2">
              {output.logs.stdout && (
                <pre className="max-h-48 overflow-auto rounded-sp-sm border border-sp-line bg-sp-surface p-2.5 font-mono text-xs text-sp-text">
                  {output.logs.stdout}
                </pre>
              )}
              {output.logs.stderr && (
                <pre className="max-h-48 overflow-auto rounded-sp-sm border border-sp-danger-text/30 bg-sp-danger-bg p-2.5 font-mono text-xs text-sp-danger-text">
                  {output.logs.stderr}
                </pre>
              )}
              {output.logs.truncated && output.logs.full_log_rel_path && (
                <div className="text-xs text-sp-text-muted">
                  {t("agent.geoCompute.logsTruncated", {
                    path: output.logs.full_log_rel_path,
                  })}
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
