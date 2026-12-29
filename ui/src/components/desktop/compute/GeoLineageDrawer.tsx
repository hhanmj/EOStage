import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  Copy,
  Download,
  FileCode2,
  FolderOpen,
  GitBranch,
  Package,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import { revealLocalDirectory } from "../../../lib/bridge.ts";
import { formatBridgeErrorValue } from "../../../lib/bridgeErrorFormat.ts";
import {
  computeExportLineageBundle,
  computeExportReproScript,
  computeReadRunManifest,
  computeReadWorkspaceLineage,
  computeSaveReproScript,
  computeVerifyLineageChain,
  formatPythonEnvLabel,
  middleTruncatePath,
} from "../../../lib/workspaceComputeBridge.ts";
import type {
  LineageBundleExportResult,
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

function formatLineageError(err: unknown): string {
  if (err instanceof Error) {
    const withMeta = err as Error & { code?: unknown; context?: unknown };
    if (typeof withMeta.code === "string" && withMeta.code.trim()) {
      const base = formatBridgeErrorValue(withMeta);
      const ctx = typeof withMeta.context === "string" ? withMeta.context.trim() : "";
      return ctx && !base.includes(ctx) ? `${base} (${ctx})` : base;
    }
    return err.message;
  }
  if (err && typeof err === "object") {
    const record = err as Record<string, unknown>;
    const base = formatBridgeErrorValue(record);
    const ctx = typeof record.context === "string" ? record.context.trim() : "";
    return ctx && !base.includes(ctx) ? `${base} (${ctx})` : base;
  }
  return String(err);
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
  const [saving, setSaving] = useState(false);
  const [exportingBundle, setExportingBundle] = useState(false);
  const [savedPath, setSavedPath] = useState<string | null>(null);
  const [bundleResult, setBundleResult] = useState<LineageBundleExportResult | null>(null);
  const [copied, setCopied] = useState(false);
  const [copiedBundlePath, setCopiedBundlePath] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const lineageSeqRef = useRef(0);
  const manifestSeqRef = useRef(0);
  const verifySeqRef = useRef(0);
  const exportSeqRef = useRef(0);
  const saveSeqRef = useRef(0);
  const bundleExportSeqRef = useRef(0);
  const copyScriptTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copyBundleTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const resetTransientOperations = useCallback(() => {
    lineageSeqRef.current += 1;
    manifestSeqRef.current += 1;
    verifySeqRef.current += 1;
    exportSeqRef.current += 1;
    saveSeqRef.current += 1;
    bundleExportSeqRef.current += 1;
    if (copyScriptTimerRef.current !== null) {
      clearTimeout(copyScriptTimerRef.current);
      copyScriptTimerRef.current = null;
    }
    if (copyBundleTimerRef.current !== null) {
      clearTimeout(copyBundleTimerRef.current);
      copyBundleTimerRef.current = null;
    }
    setLoading(false);
    setVerifying(false);
    setExporting(false);
    setSaving(false);
    setExportingBundle(false);
  }, []);

  const loadLineage = useCallback(
    async (preferredRunId: string | null) => {
      if (!workspaceId) return;
      const lineageReqId = ++lineageSeqRef.current;
      const manifestReqId = ++manifestSeqRef.current;
      setLoading(true);
      setError(null);
      try {
        const view = await computeReadWorkspaceLineage(workspaceId, 50);
        if (lineageReqId !== lineageSeqRef.current) return;
        setLineage(view);
        const targetRun =
          preferredRunId ||
          (view.entries.length > 0 ? view.entries[view.entries.length - 1].run_id : null);
        setSelectedRunId(targetRun);
        if (targetRun) {
          const man = await computeReadRunManifest(workspaceId, targetRun);
          if (
            lineageReqId !== lineageSeqRef.current ||
            manifestReqId !== manifestSeqRef.current
          ) {
            return;
          }
          setManifest(man);
        } else if (manifestReqId === manifestSeqRef.current) {
          setManifest(null);
        }
      } catch (err) {
        if (lineageReqId !== lineageSeqRef.current) return;
        setError(
          t("agent.geoCompute.failClosedError", {
            error: err instanceof Error ? err.message : String(err),
          }),
        );
        if (manifestReqId === manifestSeqRef.current) {
          setManifest(null);
        }
      } finally {
        if (lineageReqId === lineageSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [workspaceId],
  );

  useEffect(() => {
    resetTransientOperations();
    if (!open || !workspaceId) {
      return () => {
        resetTransientOperations();
      };
    }
    setLineage(null);
    setManifest(null);
    setRepro(null);
    setVerifyView(null);
    setSavedPath(null);
    setBundleResult(null);
    setCopiedBundlePath(false);
    setError(null);
    setSelectedRunId(initialRunId ?? null);
    void loadLineage(initialRunId ?? null);
    return () => {
      resetTransientOperations();
    };
  }, [open, workspaceId, initialRunId, loadLineage, resetTransientOperations]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const handleSelectRun = async (runId: string) => {
    if (!workspaceId) return;
    const reqId = ++manifestSeqRef.current;
    // Supersede run-scoped export/save operations and immediately clear their busy flags,
    // without cancelling workspace-scoped chain verification.
    exportSeqRef.current += 1;
    saveSeqRef.current += 1;
    setExporting(false);
    setSaving(false);
    setSelectedRunId(runId);
    setRepro(null);
    setSavedPath(null);
    setError(null);
    try {
      const man = await computeReadRunManifest(workspaceId, runId);
      if (reqId !== manifestSeqRef.current) return;
      setManifest(man);
    } catch (err) {
      if (reqId !== manifestSeqRef.current) return;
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
    const reqId = ++verifySeqRef.current;
    setVerifying(true);
    setError(null);
    try {
      const res = await computeVerifyLineageChain(workspaceId);
      if (reqId !== verifySeqRef.current) return;
      setVerifyView(res);
    } catch (err) {
      if (reqId !== verifySeqRef.current) return;
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (reqId === verifySeqRef.current) setVerifying(false);
    }
  };

  const handleExportRepro = async () => {
    if (!workspaceId || !selectedRunId) return;
    const reqId = ++exportSeqRef.current;
    setExporting(true);
    setSavedPath(null);
    setError(null);
    try {
      const exported = await computeExportReproScript(workspaceId, selectedRunId);
      if (reqId !== exportSeqRef.current) return;
      setRepro(exported);
    } catch (err) {
      if (reqId !== exportSeqRef.current) return;
      setError(
        t("agent.geoCompute.failClosedError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (reqId === exportSeqRef.current) setExporting(false);
    }
  };

  const scriptText = repro?.python_script ?? manifest?.repro_script ?? "";

  const handleCopyScript = async () => {
    if (!scriptText) return;
    try {
      await navigator.clipboard?.writeText(scriptText);
      setCopied(true);
      if (copyScriptTimerRef.current !== null) {
        clearTimeout(copyScriptTimerRef.current);
      }
      copyScriptTimerRef.current = setTimeout(() => {
        copyScriptTimerRef.current = null;
        setCopied(false);
      }, 1800);
    } catch {
      // Clipboard may be unavailable in headless test environments.
    }
  };

  const handleSaveScriptNative = async () => {
    if (!workspaceId || !selectedRunId) return;
    const reqId = ++saveSeqRef.current;
    setSaving(true);
    setError(null);
    try {
      const res = await computeSaveReproScript(workspaceId, selectedRunId);
      if (reqId !== saveSeqRef.current) return;
      if (!res.cancelled && res.destination) {
        setSavedPath(res.destination);
      }
    } catch (err) {
      if (reqId !== saveSeqRef.current) return;
      setError(
        t("agent.geoCompute.failClosedError", {
          error: formatLineageError(err),
        }),
      );
    } finally {
      if (reqId === saveSeqRef.current) setSaving(false);
    }
  };

  const handleExportBundle = async () => {
    if (!workspaceId) return;
    const reqId = ++bundleExportSeqRef.current;
    setExportingBundle(true);
    setBundleResult(null);
    setCopiedBundlePath(false);
    setError(null);
    try {
      const res = await computeExportLineageBundle(workspaceId, null);
      if (reqId !== bundleExportSeqRef.current) return;
      if (!res.cancelled && res.out_dir) {
        setBundleResult(res);
      }
    } catch (err) {
      if (reqId !== bundleExportSeqRef.current) return;
      setError(
        t("agent.geoCompute.failClosedError", {
          error: formatLineageError(err),
        }),
      );
    } finally {
      if (reqId === bundleExportSeqRef.current) setExportingBundle(false);
    }
  };

  const handleCopyBundlePath = async () => {
    const outDir = bundleResult?.out_dir;
    if (!outDir) return;
    try {
      await navigator.clipboard?.writeText(outDir);
      setCopiedBundlePath(true);
      if (copyBundleTimerRef.current !== null) {
        clearTimeout(copyBundleTimerRef.current);
      }
      copyBundleTimerRef.current = setTimeout(() => {
        copyBundleTimerRef.current = null;
        setCopiedBundlePath(false);
      }, 1800);
    } catch {
      // Clipboard may be unavailable in headless test environments.
    }
  };

  const handleOpenBundleFolder = async () => {
    const outDir = bundleResult?.out_dir;
    if (!outDir) return;
    try {
      const res = await revealLocalDirectory(outDir);
      if (!res.ok && res.error) {
        setError(
          t("agent.geoCompute.failClosedError", {
            error: res.error,
          }),
        );
      }
    } catch (err) {
      setError(
        t("agent.geoCompute.failClosedError", {
          error: formatLineageError(err),
        }),
      );
    }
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
      className="fixed inset-0 z-[1200] flex justify-end bg-sp-canvas/70"
      role="dialog"
      aria-modal="true"
      aria-label={t("agent.geoCompute.drawerTitle")}
      data-testid="geo-lineage-drawer"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="flex h-full w-full max-w-2xl flex-col border-l border-sp-line bg-sp-surface shadow-sp-modal">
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
            <div className="rounded-sp-card border border-sp-line bg-sp-card p-4 text-xs text-sp-text-muted">
              {t("agent.geoCompute.noWorkspaceSelected")}
            </div>
          ) : (
            <>
              {/* Chain Verification Banner */}
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-sp-card border border-sp-line bg-sp-card px-3.5 py-2.5">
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
                  data-testid="geo-lineage-verify-btn"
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
                      className={`rounded-sp-sm border px-2.5 py-1 font-mono text-xs outline-none transition-colors focus-visible:ring-1 focus-visible:ring-sp-text-secondary ${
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
                <div className="rounded-sp-card border border-dashed border-sp-line bg-sp-card/50 p-4 text-xs text-sp-text-muted">
                  {t("agent.geoCompute.noLineageEntries")}
                </div>
              )}

              {/* Active Entry Details */}
              {activeEntry && (
                <div className="space-y-3">
                  <section className="rounded-sp-card border border-sp-line bg-sp-card p-3.5">
                    <div className="text-xs font-semibold text-sp-text">
                      {t("agent.geoCompute.executionHeading")}
                    </div>
                    <div className="mt-2 space-y-1 font-mono text-xs text-sp-text-secondary">
                      <div title={activeEntry.script.rel_path} className="truncate">
                        {middleTruncatePath(activeEntry.script.rel_path)} · sha256:
                        {activeEntry.script.sha256.slice(0, 12)}
                      </div>
                      {formatPythonEnvLabel(activeEntry.env_fingerprint) && (
                        <div data-testid="geo-lineage-env-badge">
                          {formatPythonEnvLabel(activeEntry.env_fingerprint)}
                        </div>
                      )}
                    </div>
                  </section>

                  {activeEntry.inputs.length > 0 && (
                    <section className="rounded-sp-card border border-sp-line bg-sp-card p-3.5">
                      <div className="text-xs font-semibold text-sp-text">
                        {t("agent.geoCompute.inputsHeading")}
                      </div>
                      <ul className="mt-2 space-y-1.5 text-xs text-sp-text-secondary">
                        {activeEntry.inputs.map((inp) => {
                          const accessLabel =
                            inp.access === "read_only_mount" || inp.access === "R"
                              ? t("agent.geoCompute.accessReadOnlyMount")
                              : inp.access === "scratch_root" || inp.access === "W"
                                ? t("agent.geoCompute.accessWritableRoot")
                                : inp.access;
                          return (
                            <li
                              key={`${inp.alias}:${inp.uri}`}
                              title={inp.uri}
                              className="flex min-w-0 items-center gap-2"
                            >
                              <span
                                data-testid="geo-lineage-input-access-badge"
                                className="inline-flex shrink-0 items-center rounded-full border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text-secondary"
                              >
                                {accessLabel}
                              </span>
                              <span className="min-w-0 truncate font-mono">
                                {inp.alias}: {middleTruncatePath(inp.uri)}
                              </span>
                            </li>
                          );
                        })}
                      </ul>
                    </section>
                  )}

                  {activeEntry.outputs.length > 0 && (
                    <section className="rounded-sp-card border border-sp-line bg-sp-card p-3.5">
                      <div className="text-xs font-semibold text-sp-text">
                        {t("agent.geoCompute.outputsHeading")}
                      </div>
                      <ul className="mt-2 space-y-1 font-mono text-xs text-sp-text-secondary">
                        {activeEntry.outputs.map((out) => (
                          <li
                            key={`${out.rel_path}:${out.sha256}`}
                            title={out.rel_path}
                            className="truncate"
                          >
                            {middleTruncatePath(out.rel_path)} · sha256:{out.sha256.slice(0, 12)}
                          </li>
                        ))}
                      </ul>
                    </section>
                  )}
                </div>
              )}

              {/* Standalone Repro Script */}
              {selectedRunId && (
                <section className="rounded-sp-card border border-sp-line bg-sp-card p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-sp-text">
                      <FileCode2 className="h-3.5 w-3.5 text-sp-accent" />
                      {t("agent.geoCompute.reproScriptHeading")}
                    </span>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => void handleExportRepro()}
                        disabled={exporting}
                        data-testid="geo-lineage-export-repro-btn"
                        className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2.5 py-1 text-xs font-medium text-sp-accent-ink transition-opacity hover:opacity-90 disabled:opacity-50"
                      >
                        <FileCode2 className="h-3 w-3" />
                        {exporting
                          ? t("agent.geoCompute.exportingRepro")
                          : t("agent.geoCompute.exportReproBtn")}
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleExportBundle()}
                        disabled={exportingBundle || loading}
                        data-testid="geo-lineage-export-bundle-btn"
                        className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover disabled:opacity-50"
                      >
                        <Package className="h-3 w-3" />
                        {exportingBundle
                          ? t("agent.geoCompute.exportingBundle")
                          : t("agent.geoCompute.exportBundleBtn")}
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
                            onClick={() => void handleSaveScriptNative()}
                            disabled={saving}
                            data-testid="geo-lineage-save-repro-btn"
                            className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover disabled:opacity-50"
                          >
                            <Download className="h-3 w-3" />
                            {saving
                              ? t("agent.geoCompute.savingReproBtn")
                              : t("agent.geoCompute.downloadReproBtn")}
                          </button>
                        </>
                      )}
                    </div>
                  </div>

                  {savedPath && (
                    <div
                      className="mt-2 rounded-sp-sm border border-sp-line bg-sp-success-bg px-2.5 py-1.5 font-mono text-xs text-sp-success-text"
                      data-testid="geo-lineage-saved-notice"
                      title={savedPath}
                    >
                      {t("agent.geoCompute.savedReproNotice", {
                        path: middleTruncatePath(savedPath),
                      })}
                    </div>
                  )}

                  {bundleResult?.out_dir && (
                    <div
                      className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-success-bg px-2.5 py-1.5 text-xs text-sp-success-text"
                      data-testid="geo-lineage-bundle-notice"
                    >
                      <span
                        className="min-w-0 flex-1 truncate font-mono"
                        title={bundleResult.out_dir}
                      >
                        {t("agent.geoCompute.bundleSavedNotice", {
                          count: bundleResult.entry_count,
                          path: middleTruncatePath(bundleResult.out_dir),
                        })}
                      </span>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => void handleCopyBundlePath()}
                          data-testid="geo-lineage-bundle-copy-path-btn"
                          className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
                        >
                          {copiedBundlePath ? (
                            <Check className="h-3 w-3 text-sp-success-text" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                          {copiedBundlePath
                            ? t("agent.geoCompute.bundleCopiedPathBtn")
                            : t("agent.geoCompute.bundleCopyPathBtn")}
                        </button>
                        <button
                          type="button"
                          onClick={() => void handleOpenBundleFolder()}
                          data-testid="geo-lineage-bundle-open-folder-btn"
                          className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
                        >
                          <FolderOpen className="h-3 w-3" />
                          {t("agent.geoCompute.bundleOpenFolderBtn")}
                        </button>
                      </div>
                    </div>
                  )}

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
