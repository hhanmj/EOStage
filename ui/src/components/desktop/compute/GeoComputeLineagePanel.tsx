import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  FileCode2,
  GitBranch,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  computeExportReproScript,
  computeReadWorkspaceLineage,
  middleTruncatePath,
} from "../../../lib/workspaceComputeBridge.ts";
import type { WorkspaceLineageView } from "../../../shell/api/workspaceComputeTypes.ts";

export interface GeoComputeLineagePanelProps {
  workspaceId: string | null;
  onOpenLineageDrawer: (workspaceId: string, runId?: string | null) => void;
}

export function GeoComputeLineagePanel({
  workspaceId,
  onOpenLineageDrawer,
}: GeoComputeLineagePanelProps) {
  const [expanded, setExpanded] = useState(true);
  const [lineage, setLineage] = useState<WorkspaceLineageView | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [exportingRunId, setExportingRunId] = useState<string | null>(null);
  const reqSeqRef = useRef(0);

  const refresh = useCallback(async () => {
    const reqId = ++reqSeqRef.current;
    if (!workspaceId) {
      setLineage(null);
      setError(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const view = await computeReadWorkspaceLineage(workspaceId, 20);
      if (reqId !== reqSeqRef.current) return;
      setLineage(view);
    } catch (err) {
      if (reqId !== reqSeqRef.current) return;
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (reqId === reqSeqRef.current) setLoading(false);
    }
  }, [workspaceId]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleQuickExport = async (runId: string) => {
    if (!workspaceId) return;
    setExportingRunId(runId);
    setError(null);
    try {
      await computeExportReproScript(workspaceId, runId);
      onOpenLineageDrawer(workspaceId, runId);
    } catch (err) {
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setExportingRunId(null);
    }
  };

  return (
    <section
      className="border-t border-sp-line bg-sp-surface"
      data-testid="geo-compute-lineage-panel"
    >
      <div className="flex items-center justify-between px-3 py-2">
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          className="inline-flex min-w-0 items-center gap-1.5 text-xs font-semibold text-sp-text"
        >
          {expanded ? (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          )}
          <GitBranch className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
          <span className="truncate">{t("agent.geoCompute.panelTitle")}</span>
        </button>

        <div className="flex items-center gap-1.5">
          {lineage && (
            <span
              className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium ${
                lineage.chain_verified
                  ? "bg-sp-success-bg text-sp-success-text"
                  : "bg-sp-danger-bg text-sp-danger-text"
              }`}
            >
              {lineage.chain_verified ? (
                <ShieldCheck className="h-3 w-3" />
              ) : (
                <ShieldAlert className="h-3 w-3" />
              )}
              {lineage.chain_verified
                ? t("agent.geoCompute.chainVerified")
                : t("agent.geoCompute.chainUnverified")}
            </span>
          )}
          <button
            type="button"
            onClick={() => void refresh()}
            disabled={loading || !workspaceId}
            aria-label={t("agent.geoCompute.refreshLineage")}
            title={t("agent.geoCompute.refreshLineage")}
            className="rounded-sp-sm p-1 text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          </button>
        </div>
      </div>

      {expanded && (
        <div className="space-y-2 px-3 pb-3">
          {error && (
            <div className="rounded-sp-sm border border-sp-danger-text/30 bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text">
              {error}
            </div>
          )}

          {!workspaceId ? (
            <div className="text-xs text-sp-text-muted">
              {t("agent.geoCompute.noWorkspaceSelected")}
            </div>
          ) : !lineage || lineage.entries.length === 0 ? (
            <div className="text-xs text-sp-text-muted">
              {t("agent.geoCompute.noLineageEntries")}
            </div>
          ) : (
            <ul className="space-y-1.5">
              {lineage.entries.slice(-5).reverse().map((entry) => (
                <li
                  key={entry.run_id}
                  className="flex items-center justify-between gap-2 rounded-sp-md border border-sp-line bg-sp-card px-2.5 py-2"
                >
                  <button
                    type="button"
                    onClick={() => onOpenLineageDrawer(workspaceId, entry.run_id)}
                    className="min-w-0 flex-1 text-left"
                  >
                    <div
                      title={entry.script.rel_path}
                      className="truncate font-mono text-xs font-medium text-sp-text"
                    >
                      {middleTruncatePath(entry.script.rel_path, 38)}
                    </div>
                    <div className="truncate font-mono text-xs text-sp-text-muted">
                      {entry.run_id} · {t("agent.geoCompute.exitCode", { code: entry.exit_code })}
                    </div>
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleQuickExport(entry.run_id)}
                    disabled={exportingRunId === entry.run_id}
                    title={t("agent.geoCompute.exportReproBtn")}
                    className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs font-medium text-sp-accent transition-colors hover:bg-sp-hover disabled:opacity-50"
                  >
                    <FileCode2 className="h-3 w-3" />
                    {t("agent.geoCompute.exportReproBtn")}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </section>
  );
}
