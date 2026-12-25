import React, { useCallback, useEffect, useState } from "react";
import {
  Check,
  Copy,
  Download,
  FileCode2,
  GitBranch,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  computeExportReproScript,
  computeReadRunManifest,
  computeReadWorkspaceLineage,
  computeVerifyLineageChain,
} from "../../../lib/workspaceComputeBridge.ts";
import type {
  LineageVerifyView,
  ReproScriptExportView,
  RunManifestView,
  WorkspaceLineageView,
} from "../../../shell/api/workspaceComputeTypes.ts";

export interface GeoLineageDrawerProps {
  open: boolean;
  workspaceId: string | null;
  initialRunId?: string | null;
  onClose: () => void;
}

export function GeoLineageDrawer({
  open,
  workspaceId,
  initialRunId = null,
  onClose,
}: GeoLineageDrawerProps) {
  const [lineage, setLineage] = useState<WorkspaceLineageView | null>(null);
  const [verifyView, setVerifyView] = useState<LineageVerifyView | null>(null);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(initialRunId);
  const [manifest, setManifest] = useState<RunManifestView | null>(null);
  const [repro, setRepro] = useState<ReproScriptExportView | null>(null);
  const [loading, setLoading] = useState(false);
  const [verifying, setVerifying] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadLineage = useCallback(async () => {
    if (!workspaceId) return;
    setLoading(true);
    setError(null);
    try {
      const view = await computeReadWorkspaceLineage(workspaceId, 50);
      setLineage(view);
      const targetRun =
        initialRunId ||
        selectedRunId ||
        (view.entries.length > 0 ? view.entries[view.entries.length - 1].run_id : null);
      setSelectedRunId(targetRun);
      if (targetRun) {
        const man = await computeReadRunManifest(workspaceId, targetRun);
        setManifest(man);
      } else {
        setManifest(null);
      }
    } catch (err) {
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
      setManifest(null);
    } finally {
      setLoading(false);
    }
  }, [workspaceId, initialRunId, selectedRunId]);

  useEffect(() => {
    if (!open || !workspaceId) return;
    setRepro(null);
    setVerifyView(null);
    if (initialRunId) setSelectedRunId(initialRunId);
    void loadLineage();
  }, [open, workspaceId, initialRunId]);

  if (!open) return null;

  const handleSelectRun = async (runId: string) => {
    if (!workspaceId) return;
    setSelectedRunId(runId);
    setRepro(null);
    setError(null);
    try {
      const man = await computeReadRunManifest(workspaceId, runId);
      setManifest(man);
    } catch (err) {
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
      setManifest(null);
    }
  };

  const handleVerifyChain = async () => {
    if (!workspaceId) return;
    setVerifying(true);
    setError(null);
    try {
      const res = await computeVerifyLineageChain(workspaceId);
      setVerifyView(res);
    } catch (err) {
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setVerifying(false);
    }
  };

  const handleExportRepro = async () => {
    if (!workspaceId || !selectedRunId) return;
    setExporting(true);
    setError(null);
    try {
      const exported = await computeExportReproScript(workspaceId, selectedRunId);
      setRepro(exported);
    } catch (err) {
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setExporting(false);
    }
  };

  const scriptText = repro?.python_script ?? manifest?.repro_script ?? "";

  const handleCopyScript = async () => {
    if (!scriptText) return;
    try {
      await navigator.clipboard?.writeText(scriptText);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard may be unavailable in headless test environments.
    }
  };

  const handleDownloadScript = () => {
    if (!scriptText) return;
    const filename = repro?.filename || `repro_${selectedRunId ?? "run"}.py`;
    const blob = new Blob([scriptText], { type: "text/x-python;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    a.click();
    URL.revokeObjectURL(url);
  };

  const chainVerified =
    verifyView !== null
      ? verifyView.verified
      : manifest !== null
        ? manifest.chain_verified
        : lineage?.chain_verified ?? false;
  const chainError = verifyView?.error ?? lineage?.chain_error ?? null;
  const activeEntry = manifest?.lineage_entry ?? null;

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-sp-canvas/70"
      role="dialog"
      aria-modal="true"
      aria-label={t("agent.geoCompute.drawerTitle")}
      data-testid="geo-lineage-drawer"
    >
      <div className="flex h-full w-full max-w-2xl flex-col border-l border-sp-line bg-sp-surface shadow-sp-lg">
        <div className="flex items-start justify-between border-b border-sp-line px-5 py-4">
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <GitBranch className="h-4 w-4 text-sp-accent" />
              <h2 className="text-sm font-semibold text-sp-text">
                {t("agent.geoCompute.drawerTitle")}
              </h2>
            </div>
            <p className="mt-1 text-xs text-sp-text-muted">
              {t("agent.geoCompute.drawerSubtitle")}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("agent.workspaceV2.close")}
            className="rounded-sp-sm p-1.5 text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {!workspaceId ? (
            <div className="rounded-card border border-sp-line bg-sp-card p-4 text-xs text-sp-text-muted">
              {t("agent.geoCompute.noWorkspaceSelected")}
            </div>
          ) : (
            <>
              {/* Chain Verification Banner */}
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-card border border-sp-line bg-sp-card px-3.5 py-2.5">
                <div className="flex items-center gap-2">
                  <span
                    className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ${
                      chainVerified
                        ? "bg-sp-success-bg text-sp-success-text"
                        : "bg-sp-danger-bg text-sp-danger-text"
                    }`}
                    data-testid="geo-lineage-chain-badge"
                  >
                    {chainVerified ? (
                      <ShieldCheck className="h-3.5 w-3.5" />
                    ) : (
                      <ShieldAlert className="h-3.5 w-3.5" />
                    )}
                    {chainVerified
                      ? t("agent.geoCompute.chainVerified")
                      : t("agent.geoCompute.chainUnverified")}
                  </span>
                  {lineage && (
                    <span className="text-xs text-sp-text-muted">
                      {t("agent.geoCompute.runsCount", { count: lineage.total_entries })}
                    </span>
                  )}
                </div>

                <button
                  type="button"
                  onClick={() => void handleVerifyChain()}
                  disabled={verifying || loading}
                  className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover disabled:opacity-50"
                >
                  <RefreshCw className={`h-3 w-3 ${verifying ? "animate-spin" : ""}`} />
                  {verifying
                    ? t("agent.geoCompute.verifyingChain")
                    : t("agent.geoCompute.verifyChainBtn")}
                </button>
              </div>

              {chainError && (
                <div className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
                  {t("agent.geoCompute.chainErrorDetail", { error: chainError })}
                </div>
              )}

              {error && (
                <div
                  className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
                  data-testid="geo-lineage-error"
                >
                  {error}
                </div>
              )}

              {/* Run Selector Pills */}
              {lineage && lineage.entries.length > 0 && (
                <div className="flex flex-wrap gap-1.5">
                  {lineage.entries.map((entry) => (
                    <button
                      key={entry.run_id}
                      type="button"
                      onClick={() => void handleSelectRun(entry.run_id)}
                      className={`rounded-sp-sm border px-2.5 py-1 font-mono text-xs transition-colors ${
                        selectedRunId === entry.run_id
                          ? "border-sp-accent bg-sp-hover font-medium text-sp-accent"
                          : "border-sp-line bg-sp-card text-sp-text-secondary hover:bg-sp-hover"
                      }`}
                    >
                      {entry.run_id}
                    </button>
                  ))}
                </div>
              )}

              {!loading && lineage && lineage.entries.length === 0 && !error && (
                <div className="rounded-card border border-dashed border-sp-line bg-sp-card/50 p-4 text-xs text-sp-text-muted">
                  {t("agent.geoCompute.noLineageEntries")}
                </div>
              )}

              {/* Active Entry Details */}
              {activeEntry && (
                <div className="space-y-3">
                  <section className="rounded-card border border-sp-line bg-sp-card p-3.5">
                    <div className="text-xs font-semibold text-sp-text">
                      {t("agent.geoCompute.executionHeading")}
                    </div>
                    <div className="mt-2 space-y-1 font-mono text-xs text-sp-text-secondary">
                      <div className="truncate">
                        {activeEntry.script.rel_path} · sha256:{activeEntry.script.sha256.slice(0, 12)}
                      </div>
                      <div>
                        {t("agent.geoCompute.envBadge", {
                          kind: activeEntry.env_fingerprint.kind,
                          name: activeEntry.env_fingerprint.name,
                          version: activeEntry.env_fingerprint.python_version,
                        })}
                      </div>
                    </div>
                  </section>

                  {activeEntry.inputs.length > 0 && (
                    <section className="rounded-card border border-sp-line bg-sp-card p-3.5">
                      <div className="text-xs font-semibold text-sp-text">
                        {t("agent.geoCompute.inputsHeading")}
                      </div>
                      <ul className="mt-2 space-y-1 font-mono text-xs text-sp-text-secondary">
                        {activeEntry.inputs.map((inp) => (
                          <li key={`${inp.alias}:${inp.uri}`} className="truncate">
                            [{inp.access}] {inp.alias}: {inp.uri}
                          </li>
                        ))}
                      </ul>
                    </section>
                  )}

                  {activeEntry.outputs.length > 0 && (
                    <section className="rounded-card border border-sp-line bg-sp-card p-3.5">
                      <div className="text-xs font-semibold text-sp-text">
                        {t("agent.geoCompute.outputsHeading")}
                      </div>
                      <ul className="mt-2 space-y-1 font-mono text-xs text-sp-text-secondary">
                        {activeEntry.outputs.map((out) => (
                          <li key={`${out.rel_path}:${out.sha256}`} className="truncate">
                            {out.rel_path} · sha256:{out.sha256.slice(0, 12)}
                          </li>
                        ))}
                      </ul>
                    </section>
                  )}
                </div>
              )}

              {/* Standalone Repro Script */}
              {selectedRunId && (
                <section className="rounded-card border border-sp-line bg-sp-card p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-sp-text">
                      <FileCode2 className="h-3.5 w-3.5 text-sp-accent" />
                      {t("agent.geoCompute.reproScriptHeading")}
                    </span>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => void handleExportRepro()}
                        disabled={exporting}
                        data-testid="geo-lineage-export-repro-btn"
                        className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-accent px-2.5 py-1 text-xs font-medium text-sp-accent-ink transition-opacity hover:opacity-90 disabled:opacity-50"
                      >
                        <FileCode2 className="h-3 w-3" />
                        {exporting
                          ? t("agent.geoCompute.exportingRepro")
                          : t("agent.geoCompute.exportReproBtn")}
                      </button>
                      {scriptText && (
                        <>
                          <button
                            type="button"
                            onClick={() => void handleCopyScript()}
                            className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
                          >
                            {copied ? (
                              <Check className="h-3 w-3 text-sp-success-text" />
                            ) : (
                              <Copy className="h-3 w-3" />
                            )}
                            {copied
                              ? t("agent.geoCompute.copiedReproBtn")
                              : t("agent.geoCompute.copyReproBtn")}
                          </button>
                          <button
                            type="button"
                            onClick={handleDownloadScript}
                            className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
                          >
                            <Download className="h-3 w-3" />
                            {t("agent.geoCompute.downloadReproBtn")}
                          </button>
                        </>
                      )}
                    </div>
                  </div>

                  {scriptText && (
                    <pre
                      className="mt-2.5 max-h-64 overflow-auto rounded-sp-sm border border-sp-line bg-sp-surface p-3 font-mono text-xs text-sp-text"
                      data-testid="geo-lineage-repro-code"
                    >
                      {scriptText}
                    </pre>
                  )}
                </section>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
